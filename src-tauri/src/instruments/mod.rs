use serde::{Deserialize, Serialize};
use serialport::{ClearBuffer, DataBits, FlowControl, Parity, SerialPort, StopBits};
use std::{
    io::{self, BufRead, BufReader, Write},
    sync::{
        atomic::{AtomicBool, Ordering},
        Mutex,
    },
    time::{Duration, Instant},
};
use tauri::{AppHandle, Manager};

pub(crate) mod commands;
mod modulation;
mod readback;
#[cfg(windows)]
mod visa;

const IO_TIMEOUT: Duration = Duration::from_millis(1600);
const MAX_REPLY: usize = 16 * 1024;

trait Scpi: Send {
    fn send(&mut self, command: &str) -> io::Result<()>;
    fn receive(&mut self) -> io::Result<String>;
}

struct SerialScpi(BufReader<Box<dyn SerialPort>>);

impl Scpi for SerialScpi {
    fn send(&mut self, command: &str) -> io::Result<()> {
        self.0
            .get_mut()
            .write_all(format!("{command}\n").as_bytes())
    }

    fn receive(&mut self) -> io::Result<String> {
        let mut reply = Vec::new();
        let started = Instant::now();
        loop {
            if started.elapsed() >= IO_TIMEOUT {
                return Err(io::Error::new(io::ErrorKind::TimedOut, "串口响应超时"));
            }
            let bytes = self.0.fill_buf()?;
            let end = bytes.iter().position(|byte| *byte == b'\n');
            let count = end.map_or(bytes.len(), |index| index + 1);
            if count == 0 || reply.len() + count > MAX_REPLY {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    "串口响应不完整或过长",
                ));
            }
            reply.extend_from_slice(&bytes[..count]);
            self.0.consume(count);
            if end.is_some() {
                break;
            }
        }
        Ok(String::from_utf8_lossy(&reply).trim().to_string())
    }
}

struct Session {
    io: Box<dyn Scpi>,
    failed: bool,
}

impl Session {
    fn send(&mut self, command: &str) -> Result<(), String> {
        self.io.send(command).map_err(|error| {
            self.failed = true;
            format!("发送 {command} 失败：{error}")
        })
    }

    fn query(&mut self, command: &str) -> Result<String, String> {
        self.send(command)?;
        self.io.receive().map_err(|error| {
            self.failed = true;
            format!("读取 {command} 失败：{error}")
        })
    }
}

#[derive(Clone, Copy, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum Instrument {
    Power,
    Wave,
}

#[derive(Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub(crate) enum Connection {
    Power {
        port: String,
        baud: u32,
        parity: SerialParity,
        stop_bits: u8,
    },
    Wave {
        resource: String,
    },
}

#[derive(Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum SerialParity {
    None,
    Odd,
    Even,
}

impl Connection {
    fn kind(&self) -> Instrument {
        match self {
            Self::Power { .. } => Instrument::Power,
            Self::Wave { .. } => Instrument::Wave,
        }
    }

    fn open(self) -> Result<Box<dyn Scpi>, String> {
        match self {
            Self::Power {
                port,
                baud,
                parity,
                stop_bits,
            } => {
                let available = crate::list_ports()?;
                if !available.contains(&port) {
                    return Err("请选择当前可用的串口".into());
                }
                if ![2400, 4800, 9600, 19200, 38400, 57600, 115200].contains(&baud) {
                    return Err("请选择电源支持的波特率".into());
                }
                let parity = match parity {
                    SerialParity::None => Parity::None,
                    SerialParity::Odd => Parity::Odd,
                    SerialParity::Even => Parity::Even,
                };
                let stop_bits = match stop_bits {
                    1 => StopBits::One,
                    2 => StopBits::Two,
                    _ => return Err("停止位应为 1 或 2".into()),
                };
                let stream = serialport::new(&port, baud)
                    .data_bits(DataBits::Eight)
                    .flow_control(FlowControl::None)
                    .parity(parity)
                    .stop_bits(stop_bits)
                    .timeout(IO_TIMEOUT)
                    .open()
                    .map_err(|e| {
                        format!("无法打开 {port}，请确认串口可用且未被终端或其他程序占用：{e}")
                    })?;
                stream
                    .clear(ClearBuffer::Input)
                    .map_err(|e| format!("无法清除串口接收缓冲：{e}"))?;
                Ok(Box::new(SerialScpi(BufReader::new(stream))))
            }
            Self::Wave { resource } => {
                if !is_usb_resource(&resource) {
                    return Err("请选择 VISA 枚举的 USBTMC 设备".into());
                }
                #[cfg(windows)]
                {
                    Ok(Box::new(visa::UsbTmc::open(&resource)?))
                }
                #[cfg(not(windows))]
                {
                    Err("USBTMC 目前使用 Windows VISA".into())
                }
            }
        }
    }
}

fn is_usb_resource(resource: &str) -> bool {
    resource.len() < 256
        && resource.starts_with("USB")
        && resource.ends_with("::INSTR")
        && resource
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b":-._".contains(&b))
        && resource.split("::").count() >= 5
}

fn matching_device(kind: Instrument, identity: &str) -> bool {
    let mut fields = identity.split(',').map(str::trim);
    if !fields
        .next()
        .is_some_and(|brand| brand.eq_ignore_ascii_case("OWON"))
    {
        return false;
    }
    let model = fields.next().unwrap_or("").to_ascii_uppercase();
    let prefix = match kind {
        Instrument::Power => ["SPE", "SPS", "SP"]
            .into_iter()
            .find(|p| model.starts_with(p)),
        Instrument::Wave => ["NDG", "XDG"].into_iter().find(|p| model.starts_with(p)),
    };
    prefix.is_some_and(|prefix| model[prefix.len()..].starts_with(|c: char| c.is_ascii_digit()))
}

#[derive(Default)]
pub(crate) struct InstrumentManager {
    power: Mutex<Option<Session>>,
    wave: Mutex<Option<Session>>,
    closing: AtomicBool,
}

#[derive(Debug, Serialize)]
pub(crate) struct InstrumentError {
    message: String,
    disconnected: bool,
}

impl InstrumentError {
    fn new(message: impl Into<String>, disconnected: bool) -> Self {
        Self {
            message: message.into(),
            disconnected,
        }
    }
}

impl InstrumentManager {
    fn slot(&self, kind: Instrument) -> &Mutex<Option<Session>> {
        match kind {
            Instrument::Power => &self.power,
            Instrument::Wave => &self.wave,
        }
    }

    fn use_slot<T>(
        &self,
        kind: Instrument,
        action: impl FnOnce(&mut Option<Session>) -> Result<T, String>,
    ) -> Result<T, InstrumentError> {
        let mut slot = self
            .slot(kind)
            .lock()
            .map_err(|_| InstrumentError::new("仪器会话异常", true))?;
        if self.closing.load(Ordering::Acquire) {
            return Err(InstrumentError::new("程序正在关闭", true));
        }
        let result = action(&mut slot);
        if self.closing.load(Ordering::Acquire)
            || slot.as_ref().is_some_and(|session| session.failed)
        {
            *slot = None;
        }
        result.map_err(|err| InstrumentError::new(err, slot.is_none()))
    }

    pub(crate) fn shutdown(&self) {
        self.closing.store(true, Ordering::Release);
        for slot in [&self.power, &self.wave] {
            // In-flight workers release their sessions on return, so exit never waits on I/O.
            if let Ok(mut slot) = slot.try_lock() {
                *slot = None;
            }
        }
    }
}

async fn blocking<T: Send + 'static>(
    action: impl FnOnce() -> Result<T, InstrumentError> + Send + 'static,
) -> Result<T, InstrumentError> {
    tauri::async_runtime::spawn_blocking(action)
        .await
        .map_err(|error| InstrumentError::new(format!("仪器任务失败：{error}"), false))?
}

#[tauri::command]
pub(crate) async fn instrument_resources(kind: Instrument) -> Result<Vec<String>, InstrumentError> {
    blocking(move || {
        let devices = match kind {
            Instrument::Power => crate::list_ports(),
            Instrument::Wave => {
                #[cfg(windows)]
                {
                    visa::resources()
                }
                #[cfg(not(windows))]
                {
                    Err("USBTMC 目前使用 Windows VISA".into())
                }
            }
        };
        devices.map_err(|err| InstrumentError::new(err, false))
    })
    .await
}

#[tauri::command]
pub(crate) async fn instrument_connect(
    app: AppHandle,
    config: Connection,
) -> Result<String, InstrumentError> {
    blocking(move || {
        let kind = config.kind();
        app.state::<InstrumentManager>().use_slot(kind, |slot| {
            if slot.is_some() {
                return Err("请先断开当前仪器连接".into());
            }
            let mut session = Session {
                io: config.open()?,
                failed: false,
            };
            let identity = readback::required(&mut session, "*IDN?", |raw| {
                let identity = readback::clean(raw);
                (identity.split(',').count() >= 3).then(|| identity.to_string())
            })?;
            if !matching_device(kind, &identity) {
                return Err(format!(
                    "设备身份与所选仪器不符：{}",
                    if identity.is_empty() {
                        "空响应"
                    } else {
                        &identity
                    }
                ));
            }
            *slot = Some(session);
            Ok(identity)
        })
    })
    .await
}

#[tauri::command]
pub(crate) async fn instrument_disconnect(
    app: AppHandle,
    kind: Instrument,
) -> Result<(), InstrumentError> {
    blocking(move || {
        app.state::<InstrumentManager>().use_slot(kind, |slot| {
            *slot = None;
            Ok(())
        })
    })
    .await
}

#[tauri::command]
pub(crate) async fn instrument_power(
    app: AppHandle,
    request: commands::PowerAction,
) -> Result<commands::PowerState, InstrumentError> {
    blocking(move || {
        app.state::<InstrumentManager>()
            .use_slot(Instrument::Power, |slot| {
                commands::power(slot.as_mut().ok_or("电源未连接")?, request)
            })
    })
    .await
}

#[tauri::command]
pub(crate) async fn instrument_wave(
    app: AppHandle,
    channel: u8,
    request: commands::WaveAction,
) -> Result<commands::WaveReply, InstrumentError> {
    blocking(move || {
        app.state::<InstrumentManager>()
            .use_slot(Instrument::Wave, |slot| {
                commands::wave(slot.as_mut().ok_or("信号源未连接")?, channel, request)
            })
    })
    .await
}
