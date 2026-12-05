use super::{
    commands::{
        carrier_shape, file_argument, file_reply, normalized_shape, send_wave, shape_command,
        stored_wave, validate_number,
    },
    readback::{clean, flag, required, Readback, Unit},
    Session,
};
use serde::{Deserialize, Serialize};
use std::{collections::BTreeMap, sync::OnceLock};

#[derive(Clone, Copy, PartialEq, Deserialize)]
#[serde(rename_all = "snake_case")]
enum Signal {
    Wave,
    Key,
    LocalKey,
}

#[derive(Deserialize)]
#[serde(rename_all = "snake_case")]
enum Carrier {
    Periodic,
    Pulse,
    Sine,
}

#[derive(Deserialize)]
struct Mode {
    id: String,
    command: String,
    signal: Signal,
    carrier: Carrier,
    parameters: Vec<Parameter>,
}

#[derive(Deserialize)]
struct Parameter {
    key: String,
    label: String,
    command: String,
    unit: Unit,
    min: f64,
    max: Option<f64>,
    index: Option<u8>,
}

fn modes() -> &'static [Mode] {
    static MODES: OnceLock<Vec<Mode>> = OnceLock::new();
    MODES.get_or_init(|| {
        serde_json::from_str(include_str!("../../../src/instrument-modulation.json"))
            .expect("valid modulation definitions")
    })
}

fn find_mode(id: &str) -> Result<&'static Mode, String> {
    modes()
        .iter()
        .find(|mode| mode.id == id)
        .ok_or_else(|| "请选择支持的调制类型".into())
}

#[derive(Default, Deserialize)]
#[serde(default)]
pub(crate) struct ModulationChanges {
    source: Option<String>,
    shape: Option<String>,
    file: Option<String>,
    rate: Option<f64>,
    pattern: Option<String>,
    parameters: BTreeMap<String, f64>,
}

#[derive(Default, Serialize)]
pub(crate) struct ModulationState {
    mode: Option<String>,
    enabled: Option<bool>,
    source: Option<String>,
    shape: Option<String>,
    file: Option<String>,
    rate: Option<f64>,
    pattern: Option<String>,
    parameters: BTreeMap<String, f64>,
    unread: Vec<String>,
}

fn signal_source(raw: &str) -> Option<String> {
    match clean(raw).to_ascii_uppercase().as_str() {
        "INT" | "INTERNAL" => Some("INT".into()),
        "EXT" | "EXTERNAL" => Some("EXT".into()),
        _ => None,
    }
}

fn internal_shape(raw: &str) -> Option<String> {
    let shape = normalized_shape(raw);
    (matches!(shape, "SIN" | "SQU" | "RAMP" | "PRN" | "EFIL") || stored_wave(shape))
        .then(|| shape.to_string())
}

fn pattern(raw: &str) -> Option<String> {
    let value = clean(raw).to_ascii_uppercase();
    matches!(value.as_str(), "01" | "10" | "PN15" | "PN21").then_some(value)
}

fn rate_command(mode: &Mode) -> &str {
    if mode.signal == Signal::Wave {
        "INTernal:FREQuency"
    } else {
        "INTernal:RATE"
    }
}

pub(super) fn read(
    session: &mut Session,
    source: &str,
    selected: Option<&str>,
) -> Result<ModulationState, String> {
    let mut read = Readback::new(session);
    let mut state = ModulationState {
        enabled: read.get(&format!("{source}:MOD:STATe?"), flag)?,
        ..Default::default()
    };
    let mode = if let Some(id) = selected {
        Some(find_mode(id)?)
    } else {
        let mut selected = None;
        if state.enabled == Some(true) {
            // Some firmware returns an empty reply for other modulation types.
            for mode in modes() {
                if read.get(&format!("{source}:{}:STATe?", mode.command), flag)? == Some(true) {
                    selected = Some(mode);
                    break;
                }
            }
        }
        selected
    };
    let Some(mode) = mode else {
        state.unread = read.unread;
        return Ok(state);
    };
    state.mode = Some(mode.id.clone());
    let prefix = format!("{source}:{}", mode.command);
    state.source = if mode.signal == Signal::LocalKey {
        Some("INT".into())
    } else {
        read.get(&format!("{prefix}:SOURce?"), signal_source)?
    };
    if state.source.as_deref() == Some("INT") {
        state.rate = read.number(&format!("{prefix}:{}?", rate_command(mode)), Unit::Hz)?;
        if mode.signal == Signal::Wave {
            state.shape = read.get(&format!("{prefix}:INTernal:FUNCtion?"), internal_shape)?;
            if state.shape.as_deref() == Some("EFIL") {
                state.file = read.get(&format!("{prefix}:INTernal:FUNCtion:EFILe?"), file_reply)?;
            }
        }
    }
    if mode.id == "BPSK" {
        state.pattern = read.get(&format!("{prefix}:DATA?"), pattern)?;
    }
    for param in &mode.parameters {
        let arg = param.index.map(|n| format!(" {n}")).unwrap_or_default();
        if let Some(n) = read.number(&format!("{prefix}:{}?{arg}", param.command), param.unit)? {
            state.parameters.insert(param.key.clone(), n);
        }
    }
    state.unread = read.unread;
    Ok(state)
}

fn writes(
    session: &mut Session,
    source: &str,
    mode: &Mode,
    changes: ModulationChanges,
) -> Result<Vec<String>, String> {
    let prefix = format!("{source}:{}", mode.command);
    let mut writes = Vec::new();
    let internal_params =
        changes.rate.is_some() || changes.shape.is_some() || changes.file.is_some();
    if let Some(input) = changes.source.as_deref() {
        if mode.signal == Signal::LocalKey || !matches!(input, "INT" | "EXT") {
            return Err("当前调制类型不支持所选信号源".into());
        }
        writes.push(format!("{prefix}:SOURce {input}"));
    }
    if internal_params && mode.signal != Signal::LocalKey {
        let input = if let Some(input) = changes.source.as_deref() {
            input.to_string()
        } else {
            required(session, &format!("{prefix}:SOURce?"), signal_source)?
        };
        if input != "INT" {
            return Err("请选择内部调制源后设置内部参数".into());
        }
    }
    if changes.file.is_some() || changes.shape.is_some() {
        if mode.signal != Signal::Wave {
            return Err("当前调制类型使用固定键控信号".into());
        }
        let command = format!("{prefix}:INTernal:FUNCtion");
        if let Some(file) = changes.file {
            let shape = if let Some(shape) = &changes.shape {
                shape.clone()
            } else {
                required(session, &format!("{command}?"), internal_shape)?
            };
            if shape != "EFIL" {
                return Err("请选择文件调制波形后设置文件路径".into());
            }
            writes.push(format!("{command}:EFILe {}", file_argument(&file)?));
        }
        if let Some(shape) = changes.shape {
            let shape = internal_shape(&shape).ok_or("不支持的内部调制波形")?;
            writes.push(format!("{command} {}", shape_command(&shape)?));
        }
    }
    if let Some(rate) = changes.rate {
        let max = if mode.signal == Signal::Wave {
            100_000.0
        } else {
            1_000_000.0
        };
        let rate = validate_number(rate, 0.002, max, "内部调制频率或键控速率")?;
        writes.push(format!("{prefix}:{} {rate}Hz", rate_command(mode)));
    }
    if let Some(value) = changes.pattern {
        let value = pattern(&value)
            .filter(|_| mode.id == "BPSK")
            .ok_or("无效的 BPSK 码型")?;
        writes.push(format!("{prefix}:DATA {value}"));
    }
    for (key, n) in changes.parameters {
        let param = mode
            .parameters
            .iter()
            .find(|field| field.key == key)
            .ok_or("当前调制类型不支持所选参数")?;
        let value = validate_number(
            n,
            param.min,
            param.max.unwrap_or(f64::INFINITY),
            &param.label,
        )?;
        let arg = param.index.map(|n| format!("{n},")).unwrap_or_default();
        writes.push(format!(
            "{prefix}:{} {arg}{value}{}",
            param.command,
            param.unit.suffix()
        ));
    }
    Ok(writes)
}

pub(super) fn apply(
    session: &mut Session,
    source: &str,
    id: &str,
    changes: ModulationChanges,
) -> Result<ModulationState, String> {
    let pending = writes(session, source, find_mode(id)?, changes)?;
    send_wave(session, pending)?;
    read(session, source, Some(id))
}

pub(super) fn output(
    session: &mut Session,
    source: &str,
    id: Option<&str>,
    enabled: bool,
) -> Result<ModulationState, String> {
    if !enabled {
        session.send(&format!("{source}:MOD:STATe OFF"))?;
        if required(session, &format!("{source}:MOD:STATe?"), flag)? {
            return Err("调制仍处于开启状态，请检查仪器面板".into());
        }
        return Ok(ModulationState {
            enabled: Some(false),
            ..Default::default()
        });
    }
    let mode = find_mode(id.ok_or("请先选择调制类型")?)?;
    let carrier = required(session, &format!("{source}:FUNC?"), carrier_shape)?;
    match mode.carrier {
        Carrier::Pulse if carrier != "PULS" => {
            return Err("PWM 需要脉冲载波，请先应用基础波形".into())
        }
        Carrier::Sine if carrier != "SIN" => {
            return Err("OSK 需要正弦载波，请先应用基础波形".into())
        }
        Carrier::Periodic if matches!(carrier.as_str(), "PRN" | "DC" | "PULS" | "HARM") => {
            return Err("此调制需要正弦、方波、锯齿或非直流任意波作为载波".into());
        }
        _ => {}
    }
    send_wave(session, vec![format!("{source}:{}:STATe ON", mode.command)])?;
    if !required(session, &format!("{source}:{}:STATe?", mode.command), flag)? {
        return Err("所选调制类型的开启回读不一致，请检查仪器面板".into());
    }
    let state = read(session, source, id)?;
    if state.enabled != Some(true) {
        return Err("调制开启状态回读不一致，请检查仪器面板".into());
    }
    Ok(state)
}
