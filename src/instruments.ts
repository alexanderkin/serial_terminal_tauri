import { invoke } from "@tauri-apps/api/core";
import builtins from "./instrument-waveforms.json";
import modulationDefinitions from "./instrument-modulation.json";
import "./instruments.css";

export const instrumentsTabId = "instruments";

export type InstrumentPickerId = `instrument-${string}`;

export function isInstrumentPicker(id: string): id is InstrumentPickerId {
  return id.startsWith("instrument-");
}

type PickerChoice = readonly [value: string, label: string, detail?: string];
type InstrumentPicker = {
  value: string;
  options: { value: string; label: string; detail?: string }[];
};
type PickerHooks = {
  renderPicker: (id: InstrumentPickerId, value: string, disabled: boolean, fieldLabel: string) => string;
  dismissPicker: () => void;
};

type Instrument = "power" | "wave";
type Channel = 1 | 2;
type Values = Record<string, string>;
type Link = {
  options: string[];
  address: string;
  identity: string;
  scanned: boolean;
  busy: boolean;
  message: string;
  error: boolean;
};
type PowerState = {
  voltage: number | null; current: number | null; ovp: number | null; ocp: number | null; output: boolean | null;
  measurement: null | {
    voltage: number | null; current: number | null; watts: number | null; mode: number | null;
    ovp: boolean | null; ocp: boolean | null; otp: boolean | null;
  };
  unread?: string[];
};
type WaveState = {
  shape: string; file: string | null; output: boolean | null; ohms: number | null; high_z?: boolean | null;
  frequency: number | null; amplitude: number | null; offset: number | null; phase: number | null;
  symmetry: number | null; width_ns: number | null; duty: number | null; rise_ns: number | null; fall_ns: number | null;
  unread?: string[];
  harmonic?: HarmonicState | null;
};
type HarmonicState = { index: number; harmonic_type: string | null; order: number | null; amplitude: number | null; phase: number | null; unread?: string[] };
type ModulationState = {
  mode: string | null; enabled: boolean | null; source: string | null; shape: string | null;
  file: string | null; rate: number | null; pattern: string | null; parameters: Record<string, number>; unread: string[];
};
type WaveReply =
  | { kind: "state"; data: WaveState }
  | { kind: "catalog"; data: string[] }
  | { kind: "harmonic"; data: HarmonicState }
  | { kind: "modulation"; data: ModulationState }
  | { kind: "phase_aligned" };
type Field = readonly [name: string, label: string, unit: string, min?: number, max?: number];

const powerFields: Field[] = [
  ["voltage", "设定电压", "V", 0], ["current", "设定电流", "A", 0],
  ["ovp", "过压保护 · OVP", "V", 0], ["ocp", "过流保护 · OCP", "A", 0],
];
const harmonicFields: Field[] = [
  ["order", "最高谐波次数", "", 2, 16],
  ["amplitude", "本次谐波幅度", "Vpp", 0],
  ["phase", "本次谐波相位", "°", 0, 360],
];
const basicWaves = [
  ["SIN", "正弦波"], ["SQU", "方波"], ["RAMP", "锯齿波"], ["PULS", "脉冲波"],
  ["PRN", "噪声"], ["ARB", "任意波"], ["HARM", "谐波"],
] as const;
const waveChoices = new Set<string>(basicWaves.map(([value]) => value).filter(value => value !== "ARB"));
const modUnits: Record<string, string> = { hz: "Hz", vpp: "Vpp", degrees: "°", percent: "%", seconds: "s" };
const modWaveChoices: readonly PickerChoice[] = [
  ["SIN", "正弦波"], ["SQU", "方波"], ["RAMP", "锯齿波"], ["PRN", "噪声"],
  ["EMEM", "编辑存储器"], ["EFIL", "仪器存储文件"],
];
type ModulationMode = typeof modulationDefinitions[number];
const baudRates = ["2400", "4800", "9600", "19200", "38400", "57600", "115200"];

function newLink(): Link {
  return { options: [], address: "", identity: "", scanned: false, busy: false, message: "", error: false };
}

function escape(value: string | number): string {
  return String(value).replace(/[&<>"']/g, char => ({
    "&": "&amp;", "<": "&lt;", ">": "&gt;", '"': "&quot;", "'": "&#39;",
  })[char]!);
}

function format(value: number | null | undefined): string {
  return value == null ? "" : String(Number(value.toPrecision(10)));
}

function numberField(field: Field, values: Values, scope: string, readOnly = false): string {
  const [name, label, unit, min, max] = field;
  return `<label class="instrument-field">
    <span>${label}</span>
    <span class="instrument-value">
      <input class="text-input" type="number" step="any" data-scope="${scope}" name="${name}"
        value="${escape(values[name] ?? "")}" ${min == null ? "" : `min="${min}"`} ${max == null ? "" : `max="${max}"`}
        ${readOnly ? 'readonly title="切换脉冲宽度设置方式后可编辑"' : ""}>
      ${unit ? `<span aria-hidden="true">${unit}</span>` : ""}
    </span>
  </label>`;
}

function valuesFrom<T extends object>(fields: Field[], state: T): Values {
  const record = state as Record<string, unknown>;
  return Object.fromEntries(fields.map(([key]) => [key, format(record[key] as number | null | undefined)]));
}

function readbackNote(unread: string[] = []): string {
  if (!unread.length) return "";
  const missing = unread.map(command => escape(command)).join("、");
  return `<p class="instrument-note" role="status" title="${missing}">部分参数暂未回读，其余参数已更新。${unread.length === 1 ? `（${missing}）` : ""}</p>`;
}

function changedNumbers(fields: Field[], current: Values, initial: Values): Record<string, number> {
  const changes: Record<string, number> = {};
  for (const [key, label, , min, max] of fields) {
    const raw = current[key]?.trim() ?? "";
    if (raw === (initial[key] ?? "")) continue;
    const value = Number(raw);
    if (!raw || !Number.isFinite(value) || (min != null && value < min) || (max != null && value > max)) {
      throw new Error(`${label}超出有效范围`);
    }
    changes[key] = value;
  }
  return changes;
}

function waveFields(shape: string): Field[] {
  if (!shape) return [["offset", "偏置", "V"]];
  const fields: Field[] = [];
  if (shape !== "PRN" && shape !== "DC") fields.push(["frequency", "频率", "Hz", 0.000001]);
  if (shape !== "DC") fields.push(["amplitude", "幅度", "Vpp", 0]);
  fields.push(["offset", "偏置", "V"]);
  if (shape !== "PRN" && shape !== "DC") fields.push(["phase", "起始相位", "°", 0, 360]);
  if (shape === "RAMP") fields.push(["symmetry", "对称性", "%", 0, 100]);
  if (shape === "PULS") {
    fields.push(["width_ns", "脉宽", "ns", 0], ["duty", "占空比", "%", 0, 100]);
    fields.push(["rise_ns", "上升时间", "ns", 0], ["fall_ns", "下降时间", "ns", 0]);
  }
  return fields;
}

function waveDraft(state: WaveState): Values {
  return {
    ...valuesFrom(waveFields(state.shape), state),
    shape: state.shape, file: state.file ?? "",
    load: state.high_z === null ? "" : state.ohms == null ? "high_z" : "ohms",
    ohms: format(state.ohms),
  };
}

function modulationDraft(state: ModulationState | null): Values {
  return {
    ...Object.fromEntries(Object.entries(state?.parameters ?? {}).map(([key, value]) => [key, format(value)])),
    source: state?.source ?? "", shape: state?.shape ?? "", rate: format(state?.rate),
    file: state?.file ?? "", pattern: state?.pattern ?? "",
  };
}

function modulationFields(mode: ModulationMode, source: string): Field[] {
  const internal = source === "INT" || mode.signal === "local_key";
  const fields: Field[] = internal ? [["rate", mode.signal === "wave" ? "调制频率" : "键控速率", "Hz", 0.002]] : [];
  for (const param of mode.parameters) {
    fields.push([param.key, param.label, modUnits[param.unit], param.min, "max" in param ? param.max : undefined]);
  }
  return fields;
}

type ChannelState = {
  snapshot: WaveState | null;
  draft: Values;
  shapeEdited: boolean;
  pulseBy: "width_ns" | "duty";
  harmonicIndex: string;
  harmonic: HarmonicState | null;
  harmonicDraft: Values;
  modulationMode: string;
  modulation: ModulationState | null;
  modulationDraft: Values;
};

function newChannel(): ChannelState {
  return { snapshot: null, draft: { shape: "SIN", load: "high_z", ohms: "50" },
    shapeEdited: false,
    pulseBy: "width_ns", harmonicIndex: "2", harmonic: null, harmonicDraft: {},
    modulationMode: "", modulation: null, modulationDraft: {} };
}

function errorMessage(error: unknown): string {
  if (error && typeof error === "object" && "message" in error) return String(error.message);
  return String(error);
}

function isDisconnected(error: unknown): boolean {
  return Boolean(error && typeof error === "object" && "disconnected" in error && error.disconnected);
}

export class InstrumentsPanel {
  private readonly root = document.createElement("div");
  private readonly pickers = new Map<InstrumentPickerId, InstrumentPicker>();
  private readonly links = { power: newLink(), wave: newLink() };
  private readonly channels: Record<Channel, ChannelState> = { 1: newChannel(), 2: newChannel() };
  private selected: Instrument = "power";
  private channel: Channel = 1;
  private serial = { baud: "115200", parity: "none", stop_bits: "1" };
  private power: PowerState | null = null;
  private powerDraft: Values = {};
  private catalog: string[] = [];

  constructor(private readonly pickerHooks: PickerHooks) {
    this.root.className = "instruments";
    this.root.addEventListener("click", event => {
      const button = (event.target as Element).closest<HTMLButtonElement>("button[data-command]");
      if (!button || button.disabled) return;
      void this.action(button.dataset.command!);
    });
    this.root.addEventListener("input", event => {
      const input = event.target;
      if (!(input instanceof HTMLInputElement)) return;
      const channel = this.channels[this.channel];
      if (input.dataset.scope === "power") this.powerDraft[input.name] = input.value;
      if (input.dataset.scope === "wave") channel.draft[input.name] = input.value;
      if (input.dataset.scope === "harmonic") channel.harmonicDraft[input.name] = input.value;
      if (input.dataset.scope === "modulation") channel.modulationDraft[input.name] = input.value;
    });
  }

  mount(host: HTMLElement): void {
    host.append(this.root);
    if (!this.root.hasChildNodes()) this.draw();
    const link = this.links[this.selected];
    if (!link.scanned && !link.busy) void this.scan(this.selected);
  }

  pickerOptions(id: InstrumentPickerId): InstrumentPicker["options"] {
    return this.pickers.get(id)?.options ?? [];
  }

  pickerValue(id: InstrumentPickerId): string | undefined {
    return this.pickers.get(id)?.value;
  }

  selectPickerOption(id: InstrumentPickerId, value: string): void {
    const link = this.links[this.selected];
    if (link.busy || !this.pickerOptions(id).some(option => option.value === value)) return;
    const channel = this.channels[this.channel];
    switch (id) {
      case "instrument-address": link.address = value; break;
      case "instrument-baud": this.serial.baud = value; break;
      case "instrument-parity": this.serial.parity = value; break;
      case "instrument-stop_bits": this.serial.stop_bits = value; break;
      case "instrument-wave_family":
        if (value !== "ARB" || waveChoices.has(channel.draft.shape) || !channel.draft.shape) {
          void this.selectWaveShape(value);
        }
        return;
      case "instrument-shape":
        void this.selectWaveShape(value);
        return;
      case "instrument-load":
        channel.draft.load = value;
        if (value === "ohms" && !channel.draft.ohms) channel.draft.ohms = "50";
        break;
      case "instrument-pulse_by": channel.pulseBy = value === "duty" ? "duty" : "width_ns"; break;
      case "instrument-harmonic_type": channel.harmonicDraft.harmonic_type = value; break;
      case "instrument-harmonic_index":
        channel.harmonicIndex = value;
        channel.harmonic = null;
        channel.harmonicDraft = {};
        void this.action("read_harmonic");
        return;
      case "instrument-modulation_mode":
        if (channel.modulationMode === value) return;
        channel.modulationMode = value;
        channel.modulation = null;
        channel.modulationDraft = {};
        void this.action("read_modulation_mode");
        return;
      case "instrument-modulation_source": channel.modulationDraft.source = value; break;
      case "instrument-modulation_shape": channel.modulationDraft.shape = value; break;
      case "instrument-modulation_pattern": channel.modulationDraft.pattern = value; break;
    }
    this.draw();
  }

  private async selectWaveShape(shape: string): Promise<void> {
    const channel = this.channel;
    const state = this.channels[channel];
    const snapshot = state.snapshot;
    if (!snapshot || (shape === state.draft.shape && !state.shapeEdited)) return;
    state.shapeEdited = shape !== snapshot.shape;
    state.draft = {
      ...(state.shapeEdited && shape !== "HARM" ? {} : waveDraft(snapshot)),
      shape,
    };

    if (shape === "ARB" || (shape === "EFIL" && state.shapeEdited)) {
      this.draw();
      return;
    }

    await this.task("wave", async () => {
      if (shape === "HARM" || !state.shapeEdited) await this.readWave(channel);
      else await this.waveRequest(channel, { op: "set", changes: { shape } });
      return `已回读 CH${channel} 波形参数`;
    });
  }

  private picker(name: string, label: string, choices: readonly PickerChoice[], value: string, disabled = false, empty = "请选择"): string {
    const id: InstrumentPickerId = `instrument-${name}`;
    const options = choices.map(([value, label, detail]) => ({ value, label, detail }));
    this.pickers.set(id, { options, value });
    const selected = options.find(option => option.value === value)?.label ?? empty;
    return `<div class="instrument-field"><span>${label}</span>
      ${this.pickerHooks.renderPicker(id, selected, disabled || !options.length, label)}</div>`;
  }

  private draw(): void {
    this.pickerHooks.dismissPicker();
    this.pickers.clear();
    const scroll = this.root.querySelector<HTMLElement>(".instrument-content")?.scrollTop ?? 0;
    const kind = this.selected;
    const link = this.links[kind];
    const wave = this.channels[this.channel];
    const snapshot = kind === "power" ? this.power : wave.snapshot;
    const output = snapshot?.output ?? undefined;
    const busy = link.busy;
    const connected = Boolean(link.identity);
    this.root.innerHTML = `
      <div class="instrument-content">
        <header class="instrument-header">
          <h1>仪器控制</h1>
          <div class="instrument-segments" role="group" aria-label="仪器类型">
            <button type="button" data-command="power" aria-pressed="${kind === "power"}">直流电源 ${this.links.power.identity ? '<i class="small-dot connected"></i>' : ""}</button>
            <button type="button" data-command="wave" aria-pressed="${kind === "wave"}">信号源 ${this.links.wave.identity ? '<i class="small-dot connected"></i>' : ""}</button>
          </div>
        </header>
        <section class="instrument-card">
          <div class="instrument-heading">
            <h2>${kind === "power" ? "串口连接" : "USBTMC 连接"}</h2>
            <span class="instrument-status"><i class="small-dot ${connected ? "connected" : "disconnected"}"></i>${connected ? "已连接" : "未连接"}</span>
          </div>
          ${this.connectionFields(kind, link)}
          ${link.identity ? `<div class="instrument-id" title="${escape(link.identity)}">${escape(link.identity)}</div>` : ""}
        </section>
        <section class="instrument-card">
          <div class="instrument-heading">
            <h2>${kind === "power" ? "电源输出" : "通道与输出"}</h2>
            <span class="instrument-status ${output ? "instrument-output-on" : ""}">${output === undefined ? "输出状态未知" : output ? "输出开启" : "输出关闭"}</span>
          </div>
          <div class="instrument-actions">
            ${kind === "wave" ? `<div class="instrument-segments" role="group" aria-label="信号源通道">
              ${([1, 2] as const).map(channel => `<button type="button" data-command="channel-${channel}" aria-pressed="${channel === this.channel}" ${busy ? "disabled" : ""}>CH${channel}</button>`).join("")}
            </div>` : ""}
            <button class="secondary-button" type="button" data-command="read" ${!connected || busy ? "disabled" : ""}>回读设备</button>
            ${kind === "wave" ? `<button class="secondary-button" type="button" data-command="align_phase"
              title="对齐 CH1 与 CH2 的输出相位" ${!connected || busy ? "disabled" : ""}>相位对齐</button>` : ""}
            <button class="secondary-button ${connected && output !== false ? "danger-button" : ""}" type="button"
              data-command="output-toggle" ${!connected || busy ? "disabled" : ""}
              ${connected && output === undefined ? 'title="输出状态未知。点击可关闭输出，也可先回读设备。"' : ""}>
              ${connected && output !== false ? "关闭输出" : "开启输出"}
            </button>
          </div>
          ${kind === "power" && this.power?.measurement ? this.measurements(this.power.measurement) : ""}
        </section>
        ${kind === "power" ? this.powerSettings(link) : `<div class="instrument-wave-layout">
          ${this.waveSettings(link, wave)}
          ${this.modulationSettings(link, wave)}
        </div>`}
      </div>
      <div class="instrument-message ${link.error ? "error-text" : ""}" role="status">${escape(busy ? "正在与仪器通信…" : link.message)}</div>`;
    this.root.querySelector<HTMLElement>(".instrument-content")!.scrollTop = scroll;
  }

  private connectionFields(kind: Instrument, link: Link): string {
    const disabled = Boolean(link.identity) || link.busy;
    return `<div class="instrument-connection ${kind === "wave" ? "instrument-usb-connection" : ""}">
      ${this.picker("address", kind === "power" ? "电源串口" : "VISA USB 设备",
        link.options.map(value => [value, value]), link.address, disabled, link.scanned ? "未发现设备" : "等待扫描")}
      ${kind === "power" ? `
        ${this.picker("baud", "波特率", baudRates.map(baud => [baud, baud]), this.serial.baud, disabled)}
        ${this.picker("parity", "校验位", [["none", "无"], ["odd", "奇校验"], ["even", "偶校验"]], this.serial.parity, disabled)}
        ${this.picker("stop_bits", "停止位", [["1", "1"], ["2", "2"]], this.serial.stop_bits, disabled)}` : ""}
      <div class="instrument-actions">
        <button class="secondary-button" type="button" data-command="scan" ${disabled ? "disabled" : ""}>刷新</button>
        <button class="secondary-button ${link.identity ? "danger-button" : "instrument-primary"}" type="button"
          data-command="connection" ${link.busy || (!link.address && !link.identity) ? "disabled" : ""}>${link.identity ? "断开连接" : "连接"}</button>
      </div>
    </div>`;
  }

  private measurements(value: NonNullable<PowerState["measurement"]>): string {
    const mode = value.mode == null ? "未知" : ["待机", "恒压 CV", "恒流 CC", "故障"][value.mode] ?? "未知";
    const faults = [value.ovp ? "过压" : "", value.ocp ? "过流" : "", value.otp ? "过温" : ""].filter(Boolean);
    return `<dl class="instrument-measurements">
      <div><dt>实测电压</dt><dd>${format(value.voltage) || "—"} <small>V</small></dd></div>
      <div><dt>实测电流</dt><dd>${format(value.current) || "—"} <small>A</small></dd></div>
      <div><dt>实测功率</dt><dd>${format(value.watts) || "—"} <small>W</small></dd></div>
      <div><dt>运行状态</dt><dd class="${faults.length ? "instrument-fault" : ""}">${faults.join(" · ") || mode}</dd></div>
    </dl>`;
  }

  private powerSettings(link: Link): string {
    return `<fieldset class="instrument-card instrument-settings" ${!link.identity || link.busy || !this.power ? "disabled" : ""}>
      <legend>设定值与保护</legend>
      <div class="instrument-grid">${powerFields.map(field => numberField(field, this.powerDraft, "power")).join("")}</div>
      ${readbackNote(this.power?.unread)}
      <div class="instrument-actions"><button class="secondary-button instrument-primary" type="button" data-command="apply">应用电源设定</button></div>
    </fieldset>`;
  }

  private waveSettings(link: Link, state: ChannelState): string {
    const { draft, snapshot } = state;
    const shape = draft.shape;
    const family = waveChoices.has(shape) ? shape : "ARB";
    const knownShape = waveChoices.has(shape) || builtins.includes(shape) || ["ARB", "DC", "EFIL"].includes(shape) || /^USER\d+$|^EMEM$/.test(shape);
    const options = Array.from(new Set([...this.catalog, ...(/^USER\d+$|^EMEM$/.test(shape) ? [shape] : [])]));
    const families: readonly PickerChoice[] = knownShape || !shape ? basicWaves : [[shape, `设备当前波形 · ${shape}`], ...basicWaves];
    const disabled = !link.identity || link.busy || !snapshot ? "disabled" : "";
    return `
      <fieldset class="instrument-card instrument-settings" ${disabled}>
        <legend>CH${this.channel} 基础波形</legend>
        <div class="instrument-grid instrument-wave-select">
          ${this.picker("wave_family", "波形类型", families, knownShape ? family : shape)}
          ${family === "ARB" && knownShape ? `
            ${this.picker("shape", "任意波形来源", [
              ["DC", "直流", "内置波形"],
              ["EFIL", "仪器存储文件"],
              ...options.map((value): PickerChoice => [value, value, value === "EMEM" ? "编辑存储器" : "仪器存储"]),
              ...builtins.map((value): PickerChoice => [value, value, "内置波形"]),
            ], shape)}
            <div class="instrument-actions"><button class="secondary-button" type="button" data-command="catalog">读取已存波形</button></div>` : ""}
          ${shape === "EFIL" ? `<label class="instrument-field"><span>仪器文件路径</span><input class="text-input" type="text" name="file" data-scope="wave" value="${escape(draft.file ?? "")}" spellcheck="false" maxlength="240"></label>` : ""}
          ${shape === "PULS" ? this.picker("pulse_by", "脉冲宽度设置方式",
            [["width_ns", "按脉宽"], ["duty", "按占空比"]], state.pulseBy) : ""}
        </div>
        ${shape === "HARM" ? '<p class="instrument-note">谐波模式由仪器面板选择。基础参数与谐波参数可一起应用。</p>' : ""}
        ${!link.busy && state.shapeEdited && shape !== "ARB" && shape !== "HARM" && snapshot?.shape
          ? `<p class="instrument-note">仪器当前波形为 ${escape(basicWaves.find(([id]) => id === snapshot.shape)?.[1] ?? snapshot.shape)}。</p>` : ""}
        ${shape === "PRN" ? '<p class="instrument-note">高斯白噪声 · 固定带宽 120 MHz</p>' : ""}
        ${!state.shapeEdited || shape === "HARM" ? readbackNote(snapshot?.unread) : ""}
        ${shape === "HARM" ? readbackNote(state.harmonic?.unread) : ""}
        ${shape === "ARB" ? "" : `<div class="instrument-grid">${waveFields(shape).map(field => numberField(field, draft, "wave",
          (field[0] === "width_ns" || field[0] === "duty") && state.pulseBy !== field[0])).join("")}
          ${this.picker("load", "负载阻抗", [["high_z", "高阻"], ["ohms", "指定阻抗"]], draft.load ?? "")}
          ${draft.load === "ohms" ? numberField(["ohms", "终端阻抗", "Ω", 1, 10000], draft, "wave") : ""}
          ${shape === "HARM" ? this.harmonicFields(state) : ""}
        </div>
        <div class="instrument-actions"><button class="secondary-button instrument-primary" type="button" data-command="apply">应用 CH${this.channel} 参数</button></div>`}
      </fieldset>`;
  }

  private harmonicFields(state: ChannelState): string {
    return `
      ${this.picker("harmonic_index", "谐波序号",
        Array.from({ length: 15 }, (_, index) => [String(index + 2), String(index + 2)]), state.harmonicIndex)}
      ${this.picker("harmonic_type", "谐波类型",
        [["EVEN", "偶次"], ["ODD", "奇次"], ["ALL", "顺序"], ["USER", "自定义"]], state.harmonicDraft.harmonic_type ?? "", !state.harmonic)}
      ${harmonicFields.map(field => numberField(field, state.harmonicDraft, "harmonic", !state.harmonic)).join("")}`;
  }

  private modulationSettings(link: Link, state: ChannelState): string {
    const { modulation, modulationDraft: draft, modulationMode } = state;
    const mode = modulationDefinitions.find(mode => mode.id === modulationMode);
    const modulationEnabled = modulation?.enabled ?? undefined;
    const offersDisable = Boolean(link.identity) && modulationEnabled !== false;
    const stored = Array.from(new Set([...this.catalog, ...(/^USER\d+$/.test(draft.shape ?? "") ? [draft.shape] : [])]));
    return `<fieldset class="instrument-card instrument-settings" ${!link.identity || link.busy ? "disabled" : ""}>
      <legend>CH${this.channel} 调制</legend>
      <div class="instrument-grid">
        ${this.picker("modulation_mode", "调制类型", modulationDefinitions.map(mode => [mode.id, mode.label]), modulationMode)}
        ${mode && mode.signal !== "local_key" ? this.picker("modulation_source", "调制源",
          [["INT", "内部"], ["EXT", "外部"]], draft.source ?? "") : ""}
        ${mode?.signal === "wave" && draft.source === "INT" ? this.picker("modulation_shape", "内部调制波形",
          [...modWaveChoices, ...stored.filter(value => value !== "EMEM").map((value): PickerChoice => [value, value, "仪器存储"])], draft.shape ?? "") : ""}
        ${mode?.signal === "wave" && draft.source === "INT" && draft.shape === "EFIL" ? `
          <label class="instrument-field"><span>调制波形文件</span>
            <input class="text-input" type="text" name="file" data-scope="modulation" value="${escape(draft.file ?? "")}" maxlength="240" spellcheck="false">
          </label>` : ""}
        ${mode?.id === "BPSK" ? this.picker("modulation_pattern", "码型",
          ["01", "10", "PN15", "PN21"].map(value => [value, value]), draft.pattern ?? "") : ""}
        ${mode ? modulationFields(mode, draft.source).map(field => numberField(field, draft, "modulation")).join("") : ""}
      </div>
      ${mode?.carrier === "pulse" ? '<p class="instrument-note">PWM 的载波需设为脉冲波。</p>' : ""}
      ${mode?.carrier === "sine" ? '<p class="instrument-note">OSK 的载波需设为正弦波。</p>' : ""}
      ${state.snapshot && state.draft.shape !== state.snapshot.shape && state.draft.shape !== "HARM"
        ? '<p class="instrument-note">载波以仪器已应用的基础波形为准。</p>' : ""}
      ${readbackNote(modulation?.unread)}
      <p class="instrument-note">${modulationEnabled === true
        ? "通道调制已开启" : modulationEnabled === false ? "通道调制已关闭" : "调制状态待回读"}</p>
      <div class="instrument-actions">
        <button class="secondary-button" type="button" data-command="read_modulation">回读当前调制</button>
        ${mode?.signal === "wave" && draft.source === "INT" ? '<button class="secondary-button" type="button" data-command="catalog">读取已存波形</button>' : ""}
        <button class="secondary-button instrument-primary" type="button" data-command="apply_modulation" ${mode && modulation ? "" : "disabled"}>应用调制参数</button>
        <button class="secondary-button ${offersDisable ? "danger-button" : ""}" type="button"
          data-command="modulation-toggle" ${offersDisable || mode ? "" : "disabled"}
          ${link.identity && modulationEnabled === undefined ? 'title="调制状态未知。点击可关闭调制，也可先回读。"' : ""}>
          ${offersDisable ? "关闭调制" : "开启调制"}
        </button>
      </div>
    </fieldset>`;
  }

  private async task(kind: Instrument, run: () => Promise<string>): Promise<void> {
    const link = this.links[kind];
    if (link.busy) return;
    const focused = document.activeElement;
    const command = focused instanceof HTMLButtonElement && this.root.contains(focused) ? focused.dataset.command : undefined;
    link.busy = true;
    link.error = false;
    if (this.selected === kind) this.draw();
    try {
      link.message = await run();
    } catch (error) {
      link.error = true;
      link.message = errorMessage(error);
      if (isDisconnected(error)) this.clearConnection(kind);
    } finally {
      link.busy = false;
      if (this.selected === kind) {
        this.draw();
        if (command && this.root.isConnected && document.activeElement === document.body) {
          this.root.querySelector<HTMLButtonElement>(`[data-command="${command}"]:not(:disabled)`)?.focus({ preventScroll: true });
        }
      }
    }
  }

  private async scan(kind: Instrument): Promise<void> {
    const link = this.links[kind];
    await this.task(kind, async () => {
      link.scanned = true;
      link.options = await invoke<string[]>("instrument_resources", { kind });
      if (!link.options.includes(link.address)) link.address = link.options[0] ?? "";
      return link.options.length ? "" : kind === "power" ? "没有可用串口" : "未发现 USBTMC 设备，请检查 USB 连接和仪器的 USBTMC 模式";
    });
  }

  private clearConnection(kind: Instrument): void {
    this.links[kind].identity = "";
    if (kind === "power") {
      this.power = null;
      this.powerDraft = {};
    } else {
      this.channels[1] = newChannel();
      this.channels[2] = newChannel();
      this.catalog = [];
    }
  }

  private async powerRequest(request: object): Promise<void> {
    const snapshot = await invoke<PowerState>("instrument_power", { request });
    this.power = snapshot;
    this.powerDraft = valuesFrom(powerFields, snapshot);
  }

  private async waveRequest(channel: Channel, request: { op: string; enabled?: boolean; [key: string]: unknown }): Promise<void> {
    const reply = await invoke<WaveReply>("instrument_wave", { channel, request });
    const state = this.channels[channel];
    if (reply.kind === "state") {
      const selected = state.draft.shape;
      state.snapshot = reply.data;
      state.shapeEdited = state.shapeEdited && selected !== reply.data.shape;
      if (!state.shapeEdited || selected === "HARM") {
        const draft = waveDraft(reply.data);
        if (!reply.data.shape || (selected === "HARM" && (state.shapeEdited || reply.data.shape === "SIN"))) {
          draft.shape = selected;
        }
        state.draft = draft;
      }
      if (reply.data.harmonic) this.updateHarmonic(state, reply.data.harmonic);
      if (request.op === "set" && state.shapeEdited && selected !== "HARM") {
        throw new Error("仪器未确认切换波形，可重新选择波形或回读设备");
      }
    } else if (reply.kind === "catalog") {
      this.catalog = reply.data;
    } else if (reply.kind === "harmonic") {
      this.updateHarmonic(state, reply.data);
    } else if (reply.kind === "modulation") {
      if (request.op === "modulation_output" && request.enabled === false && state.modulation) {
        state.modulation.enabled = false;
      } else {
        state.modulation = reply.data;
        state.modulationMode = reply.data.mode ?? "";
        state.modulationDraft = modulationDraft(reply.data);
      }
    }
  }

  private updateHarmonic(state: ChannelState, harmonic: HarmonicState): void {
    state.harmonicIndex = String(harmonic.index);
    state.harmonic = harmonic;
    state.harmonicDraft = { ...valuesFrom(harmonicFields, harmonic), harmonic_type: harmonic.harmonic_type ?? "" };
  }

  private async refresh(kind: Instrument): Promise<void> {
    if (kind === "power") await this.powerRequest({ op: "read" });
    else await this.refreshChannel(this.channel);
  }

  private async refreshChannel(channel: Channel): Promise<void> {
    await this.readWave(channel);
    const mode = this.channels[channel].modulationMode;
    if (mode) await this.waveRequest(channel, { op: "read_modulation", mode });
  }

  private async readWave(channel: Channel): Promise<void> {
    const state = this.channels[channel];
    await this.waveRequest(channel, {
      op: "read", harmonic_index: state.draft.shape === "HARM" ? Number(state.harmonicIndex) : null,
    });
  }

  private async recoverAfterWriteError(
    error: unknown,
    recover: () => Promise<void>,
    onRecoverFailure?: () => void,
  ): Promise<never> {
    if (!isDisconnected(error)) {
      try {
        await recover();
      } catch (readError) {
        if (isDisconnected(readError)) throw readError;
        onRecoverFailure?.();
      }
    }
    throw error;
  }

  private waveChanges(state: ChannelState): object {
    const { draft, snapshot } = state;
    if (!snapshot) throw new Error("请先回读通道");
    const initial = state.shapeEdited && draft.shape !== "HARM" ? {} : waveDraft(snapshot);
    const readOnly = state.pulseBy === "width_ns" ? "duty" : "width_ns";
    const changes: Record<string, unknown> = changedNumbers(waveFields(draft.shape).filter(([key]) => key !== readOnly), draft, initial);
    if (draft.shape && draft.shape !== "HARM" && draft.shape !== snapshot.shape) changes.shape = draft.shape;
    if (draft.shape === "EFIL" && (draft.file !== initial.file || changes.shape)) {
      if (!draft.file?.trim()) throw new Error("请输入仪器文件路径");
      changes.file = draft.file.trim();
    }
    if (draft.load && (draft.load !== initial.load || (draft.load === "ohms" && draft.ohms !== initial.ohms))) {
      const ohms = Number(draft.ohms);
      if (draft.load === "ohms" && (!Number.isInteger(ohms) || ohms < 1 || ohms > 10000)) {
        throw new Error("终端阻抗应为 1 至 10000 Ω 的整数");
      }
      changes.impedance = draft.load === "high_z" ? { mode: "high_z" } : { mode: "ohms", value: ohms };
    }
    return changes;
  }

  private harmonicChanges(state: ChannelState): Record<string, unknown> {
    const { harmonicDraft, harmonic } = state;
    if (state.draft.shape !== "HARM" || !harmonic) return {};
    const changes: Record<string, unknown> = changedNumbers(harmonicFields, harmonicDraft, valuesFrom(harmonicFields, harmonic));
    if ("order" in changes && !Number.isInteger(changes.order)) throw new Error("最高谐波次数应为整数");
    if (harmonicDraft.harmonic_type && harmonicDraft.harmonic_type !== harmonic.harmonic_type) {
      changes.harmonic_type = harmonicDraft.harmonic_type;
    }
    return changes;
  }

  private modulationChanges(mode: ModulationMode, state: ChannelState): object | null {
    const draft = state.modulationDraft;
    const initial = modulationDraft(state.modulation);
    const { rate, ...parameters } = changedNumbers(modulationFields(mode, draft.source), draft, initial);
    const changes: Record<string, unknown> = {};
    if (mode.signal !== "local_key" && draft.source && draft.source !== initial.source) changes.source = draft.source;
    if (mode.signal === "wave" && draft.source === "INT") {
      if (draft.shape && draft.shape !== initial.shape) changes.shape = draft.shape;
      if (draft.shape === "EFIL" && (draft.file !== initial.file || changes.shape)) {
        if (!draft.file?.trim()) throw new Error("请输入仪器内的调制波形文件路径");
        changes.file = draft.file.trim();
      }
    }
    if (mode.id === "BPSK" && draft.pattern && draft.pattern !== initial.pattern) changes.pattern = draft.pattern;
    if (rate !== undefined) changes.rate = rate;
    if (Object.keys(parameters).length) changes.parameters = parameters;
    return Object.keys(changes).length ? { ...changes, parameters } : null;
  }

  private async action(command: string): Promise<void> {
    if (command === "power" || command === "wave") {
      this.selected = command;
      this.draw();
      if (!this.links[command].scanned) await this.scan(command);
      return;
    }
    const kind = this.selected;
    const link = this.links[kind];
    if (link.busy) return;
    if (command === "scan") { await this.scan(kind); return; }
    if (command === "channel-1" || command === "channel-2") {
      const channel = command === "channel-1" ? 1 : 2;
      if (channel === this.channel) return;
      this.channel = channel;
      if (link.identity) {
        await this.task("wave", async () => {
          await this.refreshChannel(channel);
          return `已读取 CH${channel} 参数`;
        });
      } else {
        this.draw();
      }
      return;
    }
    await this.task(kind, async () => {
      if (command === "connection") {
        if (link.identity) {
          await invoke("instrument_disconnect", { kind });
          this.clearConnection(kind);
          return "已断开连接";
        }
        const config = kind === "power"
          ? { kind, port: link.address, parity: this.serial.parity, baud: Number(this.serial.baud), stop_bits: Number(this.serial.stop_bits) }
          : { kind, resource: link.address };
        link.identity = await invoke<string>("instrument_connect", { config });
        await this.refresh(kind);
        return "已读取仪器状态";
      }
      if (!link.identity) throw new Error("请先连接仪器");
      if (command === "read") {
        await this.refresh(kind);
        return "已读取仪器状态";
      }
      if (command === "output-toggle") {
        const snapshot = kind === "power" ? this.power : this.channels[this.channel].snapshot;
        const enabled = snapshot?.output === false;
        const request = { op: "output", enabled };
        if (kind === "power") {
          try {
            await this.powerRequest(request);
          } catch (error) {
            await this.recoverAfterWriteError(
              error,
              () => this.powerRequest({ op: "read" }),
              () => { if (this.power) this.power.output = null; },
            );
          }
        } else {
          const channel = this.channel;
          try {
            await this.waveRequest(channel, request);
          } catch (error) {
            await this.recoverAfterWriteError(
              error,
              () => this.readWave(channel),
              () => {
                const state = this.channels[channel];
                if (state.snapshot) state.snapshot.output = null;
              },
            );
          }
        }
        return enabled ? "设备已确认开启输出" : "设备已确认关闭输出";
      }
      if (kind === "power" && command === "apply" && this.power) {
        const changes = changedNumbers(powerFields, this.powerDraft, valuesFrom(powerFields, this.power));
        if (!Object.keys(changes).length) return "没有变更";
        try {
          await this.powerRequest({ op: "set", changes });
        } catch (error) {
          await this.recoverAfterWriteError(error, () => this.powerRequest({ op: "read" }));
        }
        return "已回读电源设定";
      }
      if (kind === "wave") {
        if (command === "align_phase") {
          await this.waveRequest(this.channel, { op: "align_phase" });
          return "已执行 CH1 / CH2 相位对齐指令";
        }
        const state = this.channels[this.channel];
        const mode = state.modulationMode;
        if (command === "read_modulation" || command === "read_modulation_mode") {
          await this.waveRequest(this.channel, { op: "read_modulation", mode: command === "read_modulation_mode" ? mode : null });
          return "已回读调制状态";
        }
        if (command === "apply_modulation") {
          const definition = modulationDefinitions.find(entry => entry.id === mode);
          if (!definition || !state.modulation) throw new Error("请先回读该调制类型");
          const changes = this.modulationChanges(definition, state);
          if (!changes) return "没有变更";
          await this.waveRequest(this.channel, { op: "set_modulation", mode, changes });
          return "已回读调制参数";
        }
        if (command === "modulation-toggle") {
          const enabled = state.modulation?.enabled === false;
          if (enabled && !mode) throw new Error("请先选择调制类型");
          if (state.modulation) state.modulation.enabled = null;
          await this.waveRequest(this.channel, { op: "modulation_output", mode: mode || null, enabled });
          return enabled ? "设备已确认开启调制" : "设备已确认关闭调制";
        }
        if (command === "apply") {
          const channel = this.channel;
          const changes = this.waveChanges(state);
          const harmonicChanges = this.harmonicChanges(state);
          if (!Object.keys(changes).length && !Object.keys(harmonicChanges).length) return "没有变更";
          const harmonic = state.draft.shape === "HARM"
            ? { index: Number(state.harmonicIndex), changes: harmonicChanges } : null;
          try {
            await this.waveRequest(channel, { op: "set", changes, harmonic });
          } catch (error) {
            await this.recoverAfterWriteError(error, () => this.readWave(channel));
          }
          return "已回读通道参数";
        }
        if (command === "catalog") {
          await this.waveRequest(this.channel, { op: "catalog" });
          return this.catalog.length ? `已读取 ${this.catalog.length} 个存储位置` : "仪器暂未返回已存波形";
        }
        const index = Number(state.harmonicIndex);
        if (command === "read_harmonic") {
          await this.waveRequest(this.channel, { op: "read_harmonic", index });
          return "已读取谐波参数";
        }
      }
      return "";
    });
  }
}
