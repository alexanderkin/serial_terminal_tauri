use super::modulation::{self, ModulationChanges, ModulationState};
use super::readback::{clean, flag, number, required, Readback, Unit};
use super::Session;
use serde::{Deserialize, Serialize};
use std::sync::OnceLock;

#[derive(Default, Deserialize)]
pub(crate) struct PowerSettings {
    voltage: Option<f64>,
    current: Option<f64>,
    ovp: Option<f64>,
    ocp: Option<f64>,
}

#[derive(Deserialize)]
#[serde(tag = "op", rename_all = "snake_case")]
pub(crate) enum PowerAction {
    Read,
    Set { changes: PowerSettings },
    Output { enabled: bool },
}

#[derive(Serialize)]
pub(crate) struct PowerState {
    voltage: Option<f64>,
    current: Option<f64>,
    ovp: Option<f64>,
    ocp: Option<f64>,
    output: Option<bool>,
    measurement: Option<Measurement>,
    unread: Vec<String>,
}

#[derive(Serialize)]
struct Measurement {
    voltage: Option<f64>,
    current: Option<f64>,
    watts: Option<f64>,
    ovp: Option<bool>,
    ocp: Option<bool>,
    otp: Option<bool>,
    mode: Option<u8>,
}

fn measurement(raw: &str) -> Option<Measurement> {
    let mut parts: Box<dyn Iterator<Item = &str>> = if raw.contains(',') {
        Box::new(raw.split(',').map(str::trim))
    } else {
        Box::new(raw.split_whitespace())
    };
    let result = Measurement {
        voltage: parts.next().and_then(|value| Unit::Volts.parse(value)),
        current: parts.next().and_then(|value| Unit::Amps.parse(value)),
        watts: parts.next().and_then(|value| Unit::Watts.parse(value)),
        ovp: parts.next().and_then(flag),
        ocp: parts.next().and_then(flag),
        otp: parts.next().and_then(flag),
        mode: parts
            .next()
            .and_then(|value| value.parse::<u8>().ok())
            .filter(|mode| *mode <= 3),
    };
    (result.voltage.is_some() || result.current.is_some() || result.watts.is_some())
        .then_some(result)
}

fn get_power(session: &mut Session) -> Result<PowerState, String> {
    let mut read = Readback::new(session);
    let mut state = PowerState {
        voltage: read.number("VOLT?", Unit::Volts)?,
        current: read.number("CURR?", Unit::Amps)?,
        ovp: read.number("VOLT:LIM?", Unit::Volts)?,
        ocp: read.number("CURR:LIM?", Unit::Amps)?,
        output: read.get("OUTP?", flag)?,
        measurement: read.get("MEAS:ALL:INFO?", measurement)?,
        unread: read.unread,
    };
    if state.measurement.as_ref().is_some_and(|measurement| {
        measurement.voltage.is_none()
            || measurement.current.is_none()
            || measurement.watts.is_none()
            || measurement.ovp.is_none()
            || measurement.ocp.is_none()
            || measurement.otp.is_none()
            || measurement.mode.is_none()
    }) {
        state.unread.push("MEAS:ALL:INFO?（部分测量值）".into());
    }
    Ok(state)
}

pub(super) fn validate_number(value: f64, min: f64, max: f64, label: &str) -> Result<f64, String> {
    if value.is_finite() && value >= min && value <= max {
        Ok(value)
    } else {
        Err(format!("{label}超出有效范围"))
    }
}

pub(super) fn switch(enabled: bool) -> &'static str {
    if enabled {
        "ON"
    } else {
        "OFF"
    }
}

pub(super) fn power(session: &mut Session, action: PowerAction) -> Result<PowerState, String> {
    match action {
        PowerAction::Read => {}
        PowerAction::Set { changes } => {
            let mut fields = [
                ("VOLT:LIM", "过压保护", changes.ovp),
                ("CURR:LIM", "过流保护", changes.ocp),
                ("VOLT", "电压", changes.voltage),
                ("CURR", "电流", changes.current),
            ];
            for (_, label, value) in fields {
                if let Some(value) = value {
                    validate_number(value, 0.0, f64::INFINITY, label)?;
                }
            }
            // When stepping down across a new limit, lower the setpoint first.
            for (limit, target, query, unit) in
                [(0, 2, "VOLT?", Unit::Volts), (1, 3, "CURR?", Unit::Amps)]
            {
                if let (Some(limit_value), Some(target_value)) = (fields[limit].2, fields[target].2)
                {
                    if target_value <= limit_value
                        && required(session, query, |raw| unit.parse(raw))? > limit_value
                    {
                        fields.swap(limit, target);
                    }
                }
            }
            for (command, _, value) in fields {
                if let Some(value) = value {
                    session.send(&format!("{command} {value}"))?;
                }
            }
        }
        PowerAction::Output { enabled } => {
            session.send(&format!("OUTP {}", switch(enabled)))?;
            let state = get_power(session)?;
            return if state.output == Some(enabled) {
                Ok(state)
            } else {
                Err("电源输出回读与设置不一致，请检查保护状态后刷新".into())
            };
        }
    }
    get_power(session)
}

#[derive(Default, Deserialize)]
pub(crate) struct WaveSettings {
    shape: Option<String>,
    file: Option<String>,
    frequency: Option<f64>,
    amplitude: Option<f64>,
    offset: Option<f64>,
    phase: Option<f64>,
    impedance: Option<Impedance>,
    symmetry: Option<f64>,
    width_ns: Option<f64>,
    duty: Option<f64>,
    rise_ns: Option<f64>,
    fall_ns: Option<f64>,
}

#[derive(Deserialize)]
#[serde(tag = "mode", rename_all = "snake_case")]
enum Impedance {
    HighZ,
    Ohms { value: u16 },
}

#[derive(Deserialize)]
#[serde(tag = "op", rename_all = "snake_case")]
pub(crate) enum WaveAction {
    Read {
        harmonic_index: Option<u8>,
    },
    AlignPhase,
    Set {
        changes: WaveSettings,
        harmonic: Option<HarmonicEdit>,
    },
    Output {
        enabled: bool,
    },
    Catalog,
    ReadHarmonic {
        index: u8,
    },
    ReadModulation {
        mode: Option<String>,
    },
    SetModulation {
        mode: String,
        changes: ModulationChanges,
    },
    ModulationOutput {
        mode: Option<String>,
        enabled: bool,
    },
}

#[derive(Deserialize)]
pub(crate) struct HarmonicEdit {
    index: u8,
    changes: HarmonicSettings,
}

#[derive(Default, Deserialize)]
pub(crate) struct HarmonicSettings {
    harmonic_type: Option<HarmonicType>,
    order: Option<u8>,
    amplitude: Option<f64>,
    phase: Option<f64>,
}

#[derive(Deserialize)]
#[serde(rename_all = "UPPERCASE")]
enum HarmonicType {
    Even,
    Odd,
    All,
    User,
}

#[derive(Serialize)]
#[serde(tag = "kind", content = "data", rename_all = "snake_case")]
pub(crate) enum WaveReply {
    State(WaveState),
    PhaseAligned,
    Catalog(Vec<String>),
    Harmonic(HarmonicState),
    Modulation(ModulationState),
}

#[derive(Serialize)]
pub(crate) struct WaveState {
    shape: String,
    file: Option<String>,
    output: Option<bool>,
    ohms: Option<f64>,
    high_z: Option<bool>,
    frequency: Option<f64>,
    amplitude: Option<f64>,
    offset: Option<f64>,
    phase: Option<f64>,
    symmetry: Option<f64>,
    width_ns: Option<f64>,
    duty: Option<f64>,
    rise_ns: Option<f64>,
    fall_ns: Option<f64>,
    harmonic: Option<HarmonicState>,
    unread: Vec<String>,
}

#[derive(Serialize)]
pub(crate) struct HarmonicState {
    index: u8,
    harmonic_type: Option<String>,
    order: Option<f64>,
    amplitude: Option<f64>,
    phase: Option<f64>,
    unread: Vec<String>,
}

fn builtins() -> &'static [String] {
    static LIST: OnceLock<Vec<String>> = OnceLock::new();
    LIST.get_or_init(|| {
        serde_json::from_str(include_str!("../../../src/instrument-waveforms.json"))
            .expect("instrument-waveforms.json must be an array of names")
    })
}

pub(super) fn stored_wave(shape: &str) -> bool {
    shape
        .strip_prefix("USER")
        .and_then(|index| index.parse::<u8>().ok())
        .is_some_and(|index| index <= 31 && shape == format!("USER{index}"))
        || shape == "EMEM"
}

pub(super) fn normalized_shape(raw: &str) -> &str {
    let value = clean(raw);
    match value.to_ascii_uppercase().as_str() {
        "SIN" | "SINUSOID" | "SINE" => "SIN",
        "SQU" | "SQUARE" => "SQU",
        "RAMP" | "SAWTOOTH" => "RAMP",
        "PULS" | "PULSE" => "PULS",
        "PRN" | "PRNOISE" | "PRNO" | "NOIS" | "NOISE" => "PRN",
        "HARM" | "HARMONIC" => "HARM",
        "EMEM" | "EMEMORY" => "EMEM",
        "EFIL" | "EFILE" => "EFIL",
        "DC" => "DC",
        _ => value,
    }
}

pub(super) fn shape_command(shape: &str) -> Result<&str, String> {
    match shape {
        "PRN" => Ok("PRNoise"),
        "EFIL" => Ok("EFILe"),
        "SIN" | "SQU" | "PULS" | "RAMP" | "DC" => Ok(shape),
        shape if stored_wave(shape) || builtins().iter().any(|item| item == shape) => Ok(shape),
        _ => Err("请选择支持的波形".into()),
    }
}

pub(super) fn carrier_shape(raw: &str) -> Option<String> {
    let shape = normalized_shape(raw);
    (shape == "HARM" || shape_command(shape).is_ok()).then(|| shape.to_string())
}

pub(super) fn file_reply(raw: &str) -> Option<String> {
    let value = clean(raw);
    (value.len() <= 240 && !value.chars().any(char::is_control)).then(|| value.to_string())
}

pub(super) fn file_argument(file: &str) -> Result<String, String> {
    if file.trim().is_empty()
        || file.len() > 240
        || !file.bytes().all(|b| b.is_ascii_graphic() || b == b' ')
        || file.contains(['"', ';', '\\'])
    {
        return Err("请输入仪器存储中的文件路径，使用 / 分隔目录".into());
    }
    Ok(format!("\"{file}\""))
}

fn get_wave(
    session: &mut Session,
    channel: u8,
    expected_shape: Option<&str>,
) -> Result<WaveState, String> {
    let source = format!("SOUR{channel}");
    let mut readback = Readback::new(session);
    let shape_command = format!("{source}:FUNC?");
    let mut shape = readback
        .get(&shape_command, carrier_shape)?
        .unwrap_or_default();
    // The first reply may still report the previous waveform while the new one loads.
    if !shape.is_empty() && expected_shape.is_some_and(|expected| expected != shape) {
        if let Some(reported) = readback.get(&shape_command, carrier_shape)? {
            shape = reported;
        }
    }
    let output = readback.get(&format!("OUTP{channel}?"), flag)?;
    let impedance = readback.get(&format!("OUTP{channel}:IMP?"), |raw| {
        if matches!(
            clean(raw).to_ascii_uppercase().as_str(),
            "INF" | "INFINITY" | "HIGHZ" | "HIGH Z"
        ) || number(raw).is_some_and(|value| value >= 9e37)
        {
            Some(None)
        } else {
            Unit::Ohms.parse(raw).filter(|value| *value > 0.0).map(Some)
        }
    })?;
    let periodic = !shape.is_empty() && shape != "PRN" && shape != "DC";
    let mut read = |suffix, unit| readback.number(&format!("{source}:{suffix}?"), unit);
    let frequency = if periodic {
        read("FREQ", Unit::Hz)?
    } else {
        None
    };
    let amplitude = if !shape.is_empty() && shape != "DC" {
        read("VOLT", Unit::Vpp)?
    } else {
        None
    };
    let offset = read("VOLT:OFFS", Unit::Volts)?;
    let symmetry = if shape == "RAMP" {
        read("FUNC:RAMP:SYMM", Unit::Percent)?
    } else {
        None
    };
    let (width_ns, duty, rise_ns, fall_ns) = if shape == "PULS" {
        (
            read("PULS:WIDT", Unit::Seconds)?.map(|n| n * 1e9),
            read("PULS:DCYC", Unit::Percent)?,
            read("PULS:TRAN:LEAD", Unit::Seconds)?.map(|n| n * 1e9),
            read("PULS:TRAN:TRA", Unit::Seconds)?.map(|n| n * 1e9),
        )
    } else {
        (None, None, None, None)
    };
    let phase = if periodic {
        read("PHAS", Unit::Degrees)?
    } else {
        None
    };
    let file = if shape == "EFIL" {
        readback.get(&format!("{source}:FUNC:EFIL?"), file_reply)?
    } else {
        None
    };
    Ok(WaveState {
        shape,
        file,
        output,
        ohms: impedance.flatten(),
        high_z: impedance.map(|ohms| ohms.is_none()),
        frequency,
        amplitude,
        offset,
        phase,
        symmetry,
        width_ns,
        duty,
        rise_ns,
        fall_ns,
        harmonic: None,
        unread: readback.unread,
    })
}

fn wave_writes(channel: u8, current: &str, settings: WaveSettings) -> Result<Vec<String>, String> {
    let source = format!("SOUR{channel}");
    let shape = settings.shape.as_deref().unwrap_or(current);
    let mut commands = Vec::new();
    if let Some(file) = settings.file {
        if shape != "EFIL" {
            return Err("请选择文件波形后设置仪器文件路径".into());
        }
        commands.push(format!("{source}:FUNC:EFIL {}", file_argument(&file)?));
    }
    if let Some(selected) = settings.shape.as_deref() {
        commands.push(format!("{source}:FUNC {}", shape_command(selected)?));
    }
    if let Some(impedance) = settings.impedance {
        let value = match impedance {
            Impedance::HighZ => "INF".into(),
            Impedance::Ohms { value } if (1..=10000).contains(&value) => value.to_string(),
            _ => return Err("负载阻抗应为 1 至 10000 Ω，或选择高阻".into()),
        };
        commands.push(format!("OUTP{channel}:IMP {value}"));
    }
    if settings.width_ns.is_some() && settings.duty.is_some() {
        return Err("脉宽和占空比联动，请一次只设置其中一个".into());
    }
    let periodic = shape != "PRN" && shape != "DC";
    for (value, suffix, unit, min, max, allowed, label) in [
        (
            settings.frequency,
            "FREQ",
            "Hz",
            1e-6,
            f64::INFINITY,
            periodic,
            "频率",
        ),
        (
            settings.amplitude,
            "VOLT",
            "Vpp",
            0.0,
            f64::INFINITY,
            shape != "DC",
            "幅度",
        ),
        (
            settings.offset,
            "VOLT:OFFS",
            "V",
            f64::NEG_INFINITY,
            f64::INFINITY,
            true,
            "偏置",
        ),
        (settings.phase, "PHAS", "DEG", 0.0, 360.0, periodic, "相位"),
        (
            settings.symmetry,
            "FUNC:RAMP:SYMM",
            "",
            0.0,
            100.0,
            shape == "RAMP",
            "对称性",
        ),
        (
            settings.width_ns,
            "PULS:WIDT",
            "ns",
            f64::MIN_POSITIVE,
            f64::INFINITY,
            shape == "PULS",
            "脉宽",
        ),
        (
            settings.duty,
            "PULS:DCYC",
            "",
            0.0,
            100.0,
            shape == "PULS",
            "占空比",
        ),
        (
            settings.rise_ns,
            "PULS:TRAN:LEAD",
            "ns",
            f64::MIN_POSITIVE,
            f64::INFINITY,
            shape == "PULS",
            "上升时间",
        ),
        (
            settings.fall_ns,
            "PULS:TRAN:TRA",
            "ns",
            f64::MIN_POSITIVE,
            f64::INFINITY,
            shape == "PULS",
            "下降时间",
        ),
    ] {
        if let Some(value) = value {
            if !allowed {
                return Err(format!("当前波形不支持设置{label}"));
            }
            let value = validate_number(value, min, max, label)?;
            commands.push(format!("{source}:{suffix} {value}{unit}"));
        }
    }
    Ok(commands)
}

fn error_queue(session: &mut Session) -> Result<Option<String>, String> {
    let status = super::readback::query(session, "SYST:ERR?", |raw| {
        let trimmed = raw.trim();
        (!trimmed.is_empty()).then(|| trimmed.to_string())
    })?
    .unwrap_or_default();
    let code = status.split(',').next().unwrap_or("").trim();
    match code.parse::<i32>() {
        Ok(0) => Ok(None),
        Ok(_) => Ok(Some(status)),
        Err(_) => Err(format!("无法解析信号源状态：{status:?}")),
    }
}

pub(super) fn send_wave(session: &mut Session, commands: Vec<String>) -> Result<(), String> {
    if commands.is_empty() {
        return Ok(());
    }
    // Identify new command failures separately from earlier readback errors.
    for _ in 0..16 {
        if error_queue(session)?.is_none() {
            for command in commands {
                session.send(&command)?;
                if let Some(err) = error_queue(session)? {
                    return Err(format!("{command}：{err}。请核对当前通道设置"));
                }
            }
            return Ok(());
        }
    }
    Err("仪器错误队列持续有错误，本次未写入，请检查仪器状态".into())
}

fn harmonic_index(index: u8) -> Result<(), String> {
    if (2..=16).contains(&index) {
        Ok(())
    } else {
        Err("谐波序号与最高次数应为 2 至 16".into())
    }
}

fn get_harmonic(session: &mut Session, source: &str, index: u8) -> Result<HarmonicState, String> {
    harmonic_index(index)?;
    let mut read = Readback::new(session);
    Ok(HarmonicState {
        index,
        harmonic_type: read.get(&format!("{source}:HARM:TYPE?"), |raw| {
            let value = clean(raw).to_ascii_uppercase();
            matches!(value.as_str(), "EVEN" | "ODD" | "ALL" | "USER").then_some(value)
        })?,
        order: read.get(&format!("{source}:HARM:ORDE?"), |raw| {
            let value = Unit::Plain.parse(raw)?;
            ((2.0..=16.0).contains(&value) && value.fract() == 0.0).then_some(value)
        })?,
        amplitude: read.number(&format!("{source}:HARM:AMPL? {index}"), Unit::Vpp)?,
        phase: read.number(&format!("{source}:HARM:PHAS? {index}"), Unit::Degrees)?,
        unread: read.unread,
    })
}

fn harmonic_writes(
    source: &str,
    index: u8,
    changes: HarmonicSettings,
) -> Result<Vec<String>, String> {
    harmonic_index(index)?;
    let mut commands = Vec::new();
    if let Some(value) = changes.harmonic_type {
        let value = match value {
            HarmonicType::Even => "EVEN",
            HarmonicType::Odd => "ODD",
            HarmonicType::All => "ALL",
            HarmonicType::User => "USER",
        };
        commands.push(format!("{source}:HARM:TYPE {value}"));
    }
    if let Some(order) = changes.order {
        harmonic_index(order)?;
        if index > order && (changes.amplitude.is_some() || changes.phase.is_some()) {
            return Err("要设置的谐波序号不能超过最高次数".into());
        }
        commands.push(format!("{source}:HARM:ORDE {order}"));
    }
    if let Some(value) = changes.amplitude {
        let value = validate_number(value, 0.0, f64::INFINITY, "谐波幅度")?;
        commands.push(format!("{source}:HARM:AMPL {index},{value}Vpp"));
    }
    if let Some(value) = changes.phase {
        let value = validate_number(value, 0.0, 360.0, "谐波相位")?;
        commands.push(format!("{source}:HARM:PHAS {index},{value}DEG"));
    }
    Ok(commands)
}

pub(super) fn wave(
    session: &mut Session,
    channel: u8,
    action: WaveAction,
) -> Result<WaveReply, String> {
    if channel != 1 && channel != 2 {
        return Err("请选择 CH1 或 CH2".into());
    }
    let source = format!("SOUR{channel}");
    let mut selected_harmonic = None;
    let mut expected_shape = None;
    match action {
        WaveAction::Read { harmonic_index } => selected_harmonic = harmonic_index,
        WaveAction::AlignPhase => {
            // Either source prefix synchronizes both channels.
            send_wave(session, vec!["SOURce1:PHASe:INITiate".into()])?;
            return Ok(WaveReply::PhaseAligned);
        }
        WaveAction::Set { changes, harmonic } => {
            expected_shape = changes.shape.clone();
            let current = if changes.shape.is_some() {
                String::new()
            } else {
                required(session, &format!("{source}:FUNC?"), carrier_shape)?
            };
            let mut commands = wave_writes(channel, &current, changes)?;
            if let Some(harmonic) = harmonic {
                if !matches!(current.as_str(), "HARM" | "SIN") {
                    return Err("请先在仪器面板切换至谐波模式，再应用谐波参数".into());
                }
                commands.extend(harmonic_writes(&source, harmonic.index, harmonic.changes)?);
                selected_harmonic = Some(harmonic.index);
            }
            send_wave(session, commands)?;
        }
        WaveAction::Output { enabled } => {
            // An OFF request must not be held back by pre-existing error-queue entries.
            session.send(&format!("OUTP{channel} {}", switch(enabled)))?;
            if required(session, &format!("OUTP{channel}?"), flag)? != enabled {
                return Err(format!("CH{channel} 输出回读与请求不一致，请检查仪器面板"));
            }
        }
        WaveAction::Catalog => {
            let slots = required(session, "DATA:CAT?", |response| {
                if response.trim() == "\"\"" {
                    return Some(Vec::new());
                }
                response
                    .split(',')
                    .map(|entry| {
                        let shape = normalized_shape(entry.trim());
                        stored_wave(shape).then(|| shape.to_string())
                    })
                    .collect::<Option<Vec<_>>>()
            })?;
            return Ok(WaveReply::Catalog(slots));
        }
        WaveAction::ReadHarmonic { index } => {
            return get_harmonic(session, &source, index).map(WaveReply::Harmonic)
        }
        WaveAction::ReadModulation { mode } => {
            return modulation::read(session, &source, mode.as_deref()).map(WaveReply::Modulation)
        }
        WaveAction::SetModulation { mode, changes } => {
            return modulation::apply(session, &source, &mode, changes).map(WaveReply::Modulation)
        }
        WaveAction::ModulationOutput { mode, enabled } => {
            return modulation::output(session, &source, mode.as_deref(), enabled)
                .map(WaveReply::Modulation)
        }
    }
    let mut state = get_wave(session, channel, expected_shape.as_deref())?;
    if let Some(index) = selected_harmonic.or_else(|| (state.shape == "HARM").then_some(2)) {
        state.harmonic = Some(get_harmonic(session, &source, index)?);
    }
    Ok(WaveReply::State(state))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::instruments::{matching_device, Connection, Instrument, Scpi, SerialParity};
    use std::{
        collections::VecDeque,
        io,
        sync::{Arc, Mutex},
    };

    struct FakeScpi {
        sent: Arc<Mutex<Vec<String>>>,
        reply: VecDeque<&'static str>,
    }

    impl Scpi for FakeScpi {
        fn send(&mut self, command: &str) -> io::Result<()> {
            self.sent.lock().unwrap().push(command.to_string());
            Ok(())
        }

        fn receive(&mut self) -> io::Result<String> {
            self.reply
                .pop_front()
                .map(str::to_string)
                .ok_or_else(|| io::Error::other("missing reply"))
        }
    }

    fn fixture(reply: &[&'static str]) -> (Session, Arc<Mutex<Vec<String>>>) {
        let sent = Arc::new(Mutex::new(Vec::new()));
        let io = FakeScpi {
            sent: sent.clone(),
            reply: reply.iter().copied().collect(),
        };
        (
            Session {
                io: Box::new(io),
                failed: false,
            },
            sent,
        )
    }

    #[test]
    fn identity_accepts_the_requested_owon_family_and_rejects_the_scope() {
        assert!(matching_device(
            Instrument::Power,
            "OWON,SPE6103,serial,FV:V5.1.0"
        ));
        assert!(matching_device(
            Instrument::Wave,
            "OWON,XDG3252,serial,SCPI:99.0 FV:V3.3.0"
        ));
        assert!(matching_device(
            Instrument::Wave,
            "OWON,NDG3202,serial,firmware"
        ));
        assert!(!matching_device(
            Instrument::Wave,
            "OWON,FDS6504,serial,firmware"
        ));
    }

    #[test]
    fn power_applies_protection_and_setpoints_without_enabling_output() {
        let (mut session, sent) = fixture(&[
            "10.0",
            "5.0",
            "12.0",
            "3.0",
            "13.0",
            "3.5",
            "ON",
            "12.051,2.5,30.127,OFF,0,OFF,1",
        ]);
        let changes = PowerSettings {
            ovp: Some(13.0),
            voltage: Some(12.0),
            ocp: Some(3.5),
            current: Some(3.0),
        };
        let state = power(&mut session, PowerAction::Set { changes }).unwrap();
        assert_eq!(state.output, Some(true));
        assert_eq!(state.measurement.unwrap().mode, Some(1));
        assert_eq!(
            *sent.lock().unwrap(),
            [
                "VOLT?",
                "CURR?",
                "VOLT:LIM 13",
                "CURR 3",
                "VOLT 12",
                "CURR:LIM 3.5",
                "VOLT?",
                "CURR?",
                "VOLT:LIM?",
                "CURR:LIM?",
                "OUTP?",
                "MEAS:ALL:INFO?",
            ]
        );
    }

    #[test]
    fn pulse_edits_target_only_the_selected_channel_and_validate_before_sending() {
        let settings = WaveSettings {
            shape: Some("PULS".into()),
            frequency: Some(1e6),
            duty: Some(25.0),
            rise_ns: Some(10.0),
            fall_ns: Some(12.0),
            ..Default::default()
        };
        assert_eq!(
            wave_writes(2, "SIN", settings).unwrap(),
            [
                "SOUR2:FUNC PULS",
                "SOUR2:FREQ 1000000Hz",
                "SOUR2:PULS:DCYC 25",
                "SOUR2:PULS:TRAN:LEAD 10ns",
                "SOUR2:PULS:TRAN:TRA 12ns",
            ]
        );
        assert!(wave_writes(
            1,
            "PULS",
            WaveSettings {
                width_ns: Some(1.0),
                duty: Some(2.0),
                ..Default::default()
            }
        )
        .is_err());
        assert!(wave_writes(
            1,
            "PRN",
            WaveSettings {
                frequency: Some(1.0),
                ..Default::default()
            }
        )
        .is_err());
        assert!(wave_writes(
            1,
            "EFIL",
            WaveSettings {
                file: Some("test\";OUTP1 ON".into()),
                ..Default::default()
            }
        )
        .is_err());
        assert_eq!(shape_command("NegRamp").unwrap(), "NegRamp");
    }

    #[test]
    fn a_rejected_wave_command_stops_later_writes() {
        let (mut session, sent) = fixture(&["0,\"No error\"", "-222,\"Data out of range\""]);
        assert!(send_wave(
            &mut session,
            vec!["SOUR1:FREQ 42Hz".into(), "SOUR1:VOLT 1Vpp".into()]
        )
        .is_err());
        assert_eq!(
            *sent.lock().unwrap(),
            ["SYST:ERR?", "SOUR1:FREQ 42Hz", "SYST:ERR?"]
        );
    }

    #[test]
    fn send_wave_retries_blank_error_queue_reply_once() {
        let (mut session, sent) = fixture(&["", "0,\"No error\"", "", "0,\"No error\""]);
        send_wave(&mut session, vec!["SOUR1:FREQ 1000Hz".into()]).unwrap();
        assert_eq!(
            *sent.lock().unwrap(),
            [
                "SYST:ERR?",
                "SYST:ERR?",
                "SOUR1:FREQ 1000Hz",
                "SYST:ERR?",
                "SYST:ERR?",
            ]
        );
    }

    #[test]
    fn phase_alignment_synchronizes_both_channels_with_one_command() {
        for selected in [1, 2] {
            let (mut session, sent) = fixture(&["0,\"No error\"", "0,\"No error\""]);
            let reply = wave(&mut session, selected, WaveAction::AlignPhase).unwrap();
            assert_eq!(
                serde_json::to_value(reply).unwrap(),
                serde_json::json!({"kind":"phase_aligned"})
            );
            assert_eq!(
                *sent.lock().unwrap(),
                ["SYST:ERR?", "SOURce1:PHASe:INITiate", "SYST:ERR?"]
            );
        }
    }

    #[test]
    fn wave_readback_preserves_channel_impedance_and_converts_units() {
        let (mut session, sent) = fixture(&[
            "Pulse",
            "0",
            "9.9E+37",
            "1e3",
            "3",
            "-1",
            "2e-4",
            "20",
            "1e-8",
            "2e-8",
            "1.570796327",
        ]);
        let state = get_wave(&mut session, 2, None).unwrap();
        assert_eq!(state.output, Some(false));
        assert_eq!(state.shape, "PULS");
        assert_eq!(state.ohms, None);
        assert!((state.phase.unwrap() - 90.0).abs() < 1e-6);
        assert_eq!(state.rise_ns, Some(10.0));
        assert!(sent
            .lock()
            .unwrap()
            .iter()
            .all(|cmd| cmd.contains("2") && cmd.ends_with('?')));
    }

    #[test]
    fn read_wave_keeps_ramp_and_reads_symmetry_without_writing() {
        let (mut session, sent) = fixture(&["Ramp", "1", "50", "1000", "2", "0", "45 PCT", "0"]);
        let reply = wave(
            &mut session,
            2,
            WaveAction::Read {
                harmonic_index: None,
            },
        )
        .unwrap();
        let WaveReply::State(state) = reply else {
            panic!("wave state expected")
        };
        assert_eq!(state.shape, "RAMP");
        assert_eq!(state.symmetry, Some(45.0));
        let sent = sent.lock().unwrap();
        assert!(sent
            .iter()
            .any(|command| command == "SOUR2:FUNC:RAMP:SYMM?"));
        assert!(sent.iter().all(|command| command.ends_with('?')));
    }

    #[test]
    fn selecting_pulse_waits_for_shape_readback_and_queries_pulse_parameters() {
        let (mut session, sent) = fixture(&[
            "0,\"No error\"",
            "0,\"No error\"",
            "SIN",
            "Pulse",
            "0",
            "50",
            "1000",
            "2",
            "0",
            "100 NS",
            "25",
            "10 NS",
            "12 NS",
            "0",
        ]);
        let WaveReply::State(state) = wave(
            &mut session,
            2,
            WaveAction::Set {
                changes: WaveSettings {
                    shape: Some("PULS".into()),
                    ..Default::default()
                },
                harmonic: None,
            },
        )
        .unwrap() else {
            panic!("wave state expected")
        };
        assert_eq!(state.shape, "PULS");
        assert!((state.width_ns.unwrap() - 100.0).abs() < 1e-6);
        assert_eq!(state.duty, Some(25.0));
        assert!((state.rise_ns.unwrap() - 10.0).abs() < 1e-6);
        assert!((state.fall_ns.unwrap() - 12.0).abs() < 1e-6);
        let sent = sent.lock().unwrap();
        assert_eq!(
            &sent[1..5],
            &["SOUR2:FUNC PULS", "SYST:ERR?", "SOUR2:FUNC?", "SOUR2:FUNC?"]
        );
        assert!(sent.iter().skip(2).all(|command| command.ends_with('?')));
    }

    #[test]
    fn apply_combines_base_and_harmonic_changes_and_returns_both_readbacks() {
        let (mut session, sent) = fixture(&[
            "SIN",
            "0,\"No error\"",
            "0,\"No error\"",
            "0,\"No error\"",
            "SIN",
            "1",
            "50",
            "1000",
            "2",
            "0.125",
            "0",
            "EVEN",
            "5",
            "2",
            "0",
        ]);
        let reply = wave(
            &mut session,
            1,
            WaveAction::Set {
                changes: WaveSettings {
                    offset: Some(0.125),
                    ..Default::default()
                },
                harmonic: Some(HarmonicEdit {
                    index: 2,
                    changes: HarmonicSettings {
                        order: Some(5),
                        ..Default::default()
                    },
                }),
            },
        )
        .unwrap();
        let WaveReply::State(state) = reply else {
            panic!("wave state expected")
        };
        assert_eq!(state.offset, Some(0.125));
        let harmonic = state.harmonic.unwrap();
        assert_eq!(harmonic.index, 2);
        assert_eq!(harmonic.order, Some(5.0));
        let sent = sent.lock().unwrap();
        assert!(sent
            .iter()
            .any(|command| command == "SOUR1:VOLT:OFFS 0.125V"));
        assert!(sent.iter().any(|command| command == "SOUR1:HARM:ORDE 5"));
        assert!(!sent
            .iter()
            .any(|command| command.starts_with("SOUR1:FUNC ")));
    }

    #[test]
    fn phase_readback_uses_the_reported_unit_and_retries_a_blank_reply() {
        let command = "SOUR1:PHAS?";
        let (mut session, sent) = fixture(&["", "90 DEG"]);
        assert_eq!(
            super::super::readback::query(&mut session, command, |raw| Unit::Degrees.parse(raw))
                .unwrap(),
            Some(90.0)
        );
        assert_eq!(*sent.lock().unwrap(), [command, command]);
        assert!((Unit::Degrees.parse("1.570796327 RAD").unwrap() - 90.0).abs() < 1e-6);
        assert_eq!(Unit::Degrees.parse("180°\0"), Some(180.0));
        assert_eq!(Unit::Degrees.parse("9.9E+37"), None);
    }

    #[test]
    fn invalid_phase_does_not_hide_the_rest_of_the_channel_state() {
        let (mut session, sent) = fixture(&["SIN", "1", "50", "2000", "3", "0.2", "", "NAN"]);
        let state = get_wave(&mut session, 1, None).unwrap();
        assert_eq!(state.phase, None);
        assert_eq!(state.frequency, Some(2000.0));
        assert_eq!(state.amplitude, Some(3.0));
        assert_eq!(state.offset, Some(0.2));
        assert_eq!(state.output, Some(true));
        assert_eq!(state.unread, ["SOUR1:PHAS?"]);
        assert!(!session.failed);
        assert_eq!(
            sent.lock()
                .unwrap()
                .iter()
                .filter(|cmd| *cmd == "SOUR1:PHAS?")
                .count(),
            2
        );
    }

    #[test]
    fn power_and_wave_recover_other_fields_with_units_without_hiding_unknown_values() {
        let (mut supply, _) = fixture(&[
            "",
            "12000 mV",
            "2A",
            "NAN",
            "9.9e37",
            "2.5A",
            "OFF",
            "11.9 V, 800 mA, 9.52 W, OFF, OFF, OFF, 1",
        ]);
        let power = get_power(&mut supply).unwrap();
        assert_eq!(power.voltage, Some(12.0));
        assert_eq!(power.ovp, None);
        assert_eq!(power.ocp, Some(2.5));
        assert_eq!(power.measurement.unwrap().current, Some(0.8));
        assert_eq!(power.unread, ["VOLT:LIM?"]);

        let (mut generator, _) = fixture(&[
            "RAMP", "?", "", "INF", "=", "2 kHz", "330 mVpp", "0.5 V", "", "25PCT", "90 DEG",
        ]);
        let wave = get_wave(&mut generator, 2, None).unwrap();
        assert_eq!(wave.output, None);
        assert_eq!(wave.high_z, Some(true));
        assert_eq!(wave.frequency, Some(2000.0));
        assert_eq!(wave.amplitude, Some(0.33));
        assert_eq!(wave.symmetry, Some(25.0));
        assert_eq!(wave.unread, ["OUTP2?"]);
        assert!(!generator.failed);
    }

    #[test]
    fn harmonic_partial_reply_keeps_metadata_and_valid_amplitude() {
        let (mut session, _) = fixture(&["ODD", "", "16", "2300 mVpp", "?", ""]);
        let harmonic = get_harmonic(&mut session, "SOUR2", 3).unwrap();
        assert_eq!(harmonic.harmonic_type.as_deref(), Some("ODD"));
        assert_eq!(harmonic.order, Some(16.0));
        assert!((harmonic.amplitude.unwrap() - 2.3).abs() < 1e-9);
        assert_eq!(harmonic.phase, None);
        assert_eq!(harmonic.unread, ["SOUR2:HARM:PHAS? 3"]);
    }

    #[test]
    fn separate_am_settings_and_modulation_output_do_not_change_carrier_or_output() {
        let (mut session, sent) = fixture(&[
            "-113,\"Previous query error\"",
            "0,\"No error\"",
            "0,\"No error\"",
            "0,\"No error\"",
            "0,\"No error\"",
            "0",
            "Internal",
            "2 kHz",
            "SQUARE",
            "",
            "60 PCT",
            "SIN",
            "0,\"No error\"",
            "0,\"No error\"",
            "1",
            "1",
            "INT",
            "2 kHz",
            "SQU",
            "60 PCT",
            "0",
        ]);
        let changes = serde_json::from_value(serde_json::json!({
            "source":"INT", "rate":2000, "parameters":{"depth":60}
        }))
        .unwrap();
        let edited =
            serde_json::to_value(modulation::apply(&mut session, "SOUR2", "AM", changes).unwrap())
                .unwrap();
        assert_eq!(edited["enabled"], false);
        assert_eq!(edited["parameters"]["depth"], 60.0);
        assert_eq!(edited["shape"], "SQU");
        let enabled = serde_json::to_value(
            modulation::output(&mut session, "SOUR2", Some("AM"), true).unwrap(),
        )
        .unwrap();
        assert_eq!(enabled["enabled"], true);
        let stopped = serde_json::to_value(
            modulation::output(&mut session, "SOUR2", Some("AM"), false).unwrap(),
        )
        .unwrap();
        assert_eq!(stopped["enabled"], false);
        let sent = sent.lock().unwrap();
        assert!(sent
            .iter()
            .any(|cmd| cmd == "SOUR2:AM:INTernal:FREQuency 2000Hz"));
        assert!(sent.iter().any(|cmd| cmd == "SOUR2:AM:STATe ON"));
        assert!(sent.iter().any(|cmd| cmd == "SOUR2:MOD:STATe OFF"));
        assert!(!sent
            .iter()
            .any(|cmd| cmd.starts_with("SOUR2:FUNC ") || cmd.starts_with("OUTP")));
    }

    #[test]
    fn pwm_requires_pulse_and_multilevel_fsk_addresses_the_hop_index() {
        let (mut pwm, sent) = fixture(&["SIN"]);
        assert!(modulation::output(&mut pwm, "SOUR1", Some("PWM"), true).is_err());
        assert_eq!(*sent.lock().unwrap(), ["SOUR1:FUNC?"]);

        let (mut fsk, sent) = fixture(&[
            "0,\"No error\"",
            "0,\"No error\"",
            "1",
            "500Hz",
            "2MHz",
            "3MHz",
        ]);
        let changes =
            serde_json::from_value(serde_json::json!({"parameters":{"hop2":3000000}})).unwrap();
        let state =
            serde_json::to_value(modulation::apply(&mut fsk, "SOUR1", "3FSK", changes).unwrap())
                .unwrap();
        assert_eq!(state["parameters"]["hop2"], 3e6);
        assert!(sent
            .lock()
            .unwrap()
            .iter()
            .any(|cmd| cmd == "SOUR1:3FSKey:FREQuency 2,3000000Hz"));
        assert!(sent
            .lock()
            .unwrap()
            .iter()
            .any(|cmd| cmd == "SOUR1:3FSKey:FREQuency? 2"));
    }

    #[test]
    fn modulation_switch_reads_channel_status_when_editing_another_type() {
        let (mut session, sent) = fixture(&["ON", "EXT", "35 PCT"]);
        let state =
            serde_json::to_value(modulation::read(&mut session, "SOUR2", Some("AM")).unwrap())
                .unwrap();
        assert_eq!(state["enabled"], true);
        assert_eq!(state["mode"], "AM");
        assert_eq!(
            *sent.lock().unwrap(),
            ["SOUR2:MOD:STATe?", "SOUR2:AM:SOURce?", "SOUR2:AM:DEPth?"]
        );
    }

    #[test]
    fn phase_transport_failure_still_invalidates_the_session() {
        let (mut session, sent) = fixture(&[]);
        assert!(
            super::super::readback::query(&mut session, "SOUR1:PHAS?", |raw| Unit::Degrees
                .parse(raw))
            .is_err()
        );
        assert!(session.failed);
        assert_eq!(sent.lock().unwrap().len(), 1);
    }

    #[test]
    #[ignore = "read-only hardware smoke test; requires explicitly selected devices"]
    fn read_connected_instruments() {
        let port = std::env::var("SCPI_POWER_PORT").expect("SCPI_POWER_PORT");
        let resource = std::env::var("SCPI_WAVE_RESOURCE").expect("SCPI_WAVE_RESOURCE");
        #[cfg(windows)]
        assert!(super::super::visa::resources().unwrap().contains(&resource));
        let mut supply = Session {
            io: Connection::Power {
                port,
                baud: 115200,
                parity: SerialParity::None,
                stop_bits: 1,
            }
            .open()
            .unwrap(),
            failed: false,
        };
        assert!(matching_device(
            Instrument::Power,
            &supply.query("*IDN?").unwrap()
        ));
        let supply_state = get_power(&mut supply).unwrap();
        assert!(supply_state.measurement.is_some());
        let mut generator = Session {
            io: Connection::Wave { resource }.open().unwrap(),
            failed: false,
        };
        assert!(matching_device(
            Instrument::Wave,
            &generator.query("*IDN?").unwrap()
        ));
        for channel in 1..=2 {
            assert!(!get_wave(&mut generator, channel, None)
                .unwrap()
                .shape
                .is_empty());
            let am = serde_json::to_value(
                modulation::read(&mut generator, &format!("SOUR{channel}"), Some("AM")).unwrap(),
            )
            .unwrap();
            assert!(am["enabled"].is_boolean());
            assert!(am["parameters"]["depth"].is_number());
            if am["source"] == "INT" {
                assert!(am["rate"].is_number());
            }
        }
        let harmonic = get_harmonic(&mut generator, "SOUR1", 2).unwrap();
        assert!(harmonic.amplitude.is_some_and(f64::is_finite));
        assert!(harmonic.order.is_some());
        assert!(matches!(
            wave(&mut generator, 1, WaveAction::Catalog).unwrap(),
            WaveReply::Catalog(_)
        ));
    }
}
