use super::{Scpi, IO_TIMEOUT, MAX_REPLY};
use std::{
    ffi::{c_char, CString},
    io, mem,
    sync::Arc,
    thread,
    time::{Duration, Instant},
};
use windows_sys::Win32::{
    Foundation::{FreeLibrary, HMODULE},
    System::LibraryLoader::{GetProcAddress, LoadLibraryExW, LOAD_LIBRARY_SEARCH_SYSTEM32},
};

// VISA handles, counts and status are 32-bit, including on Win64. ViAttrState is pointer-sized.
type Handle = u32;
type Status = i32;
const RESOURCE_NOT_FOUND: Status = 0xBFFF0011_u32 as i32;
const MAX_COUNT: Status = 0x3FFF0006;
const TIMEOUT: Status = 0xBFFF0015_u32 as i32;
const EXCLUSIVE_LOCK: u32 = 1;
const TIMEOUT_ATTRIBUTE: u32 = 0x3FFF001A;
const BUFFER_SIZE: usize = 256; // VI_FIND_BUFLEN
const COMMAND_SETTLE: Duration = Duration::from_millis(20);
const LATE_REPLY_TIMEOUT_MS: usize = 100;

struct Library(HMODULE);

impl Drop for Library {
    fn drop(&mut self) {
        unsafe { FreeLibrary(self.0) };
    }
}

struct Visa {
    close: unsafe extern "system" fn(Handle) -> Status,
    open_rm: unsafe extern "system" fn(*mut Handle) -> Status,
    find: unsafe extern "system" fn(
        Handle,
        *const c_char,
        *mut Handle,
        *mut u32,
        *mut c_char,
    ) -> Status,
    next: unsafe extern "system" fn(Handle, *mut c_char) -> Status,
    open: unsafe extern "system" fn(Handle, *const c_char, u32, u32, *mut Handle) -> Status,
    set: unsafe extern "system" fn(Handle, u32, usize) -> Status,
    write: unsafe extern "system" fn(Handle, *const u8, u32, *mut u32) -> Status,
    read: unsafe extern "system" fn(Handle, *mut u8, u32, *mut u32) -> Status,
    _library: Library,
}

impl Visa {
    fn load() -> Result<Arc<Self>, String> {
        let dll = if cfg!(target_pointer_width = "64") {
            "visa64.dll"
        } else {
            "visa32.dll"
        };
        let name = dll.encode_utf16().chain([0]).collect::<Vec<_>>();
        let module = unsafe { LoadLibraryExW(name.as_ptr(), 0, LOAD_LIBRARY_SEARCH_SYSTEM32) };
        if module == 0 {
            return Err(format!(
                "无法加载 {dll}。请安装与程序位数匹配的 VISA 和 USBTMC 驱动"
            ));
        }
        let library = Library(module);
        // Each signature matches the corresponding export in the IVI visa.h.
        macro_rules! symbol {
            ($name:literal) => {{
                let p = unsafe { GetProcAddress(module, concat!($name, "\0").as_ptr()) }
                    .ok_or_else(|| format!("VISA 缺少入口 {}", $name))?;
                unsafe { mem::transmute(p) }
            }};
        }
        Ok(Arc::new(Self {
            close: symbol!("viClose"),
            open_rm: symbol!("viOpenDefaultRM"),
            find: symbol!("viFindRsrc"),
            next: symbol!("viFindNext"),
            open: symbol!("viOpen"),
            set: symbol!("viSetAttribute"),
            write: symbol!("viWrite"),
            read: symbol!("viRead"),
            _library: library,
        }))
    }
}

fn check(operation: &str, status: Status) -> Result<(), String> {
    if status >= 0 {
        return Ok(());
    }
    let detail = match status as u32 {
        0xBFFF0015 => "仪器响应超时",
        0xBFFF000F | 0xBFFF0055 => "资源正被其他程序占用",
        0xBFFF0000 => "VISA 运行时无法访问驱动或服务",
        0xBFFF0011 => "未找到仪器资源",
        _ => "VISA 通信失败",
    };
    Err(format!("{operation}：{detail} (0x{:08X})", status as u32))
}

struct VisaHandle {
    visa: Arc<Visa>,
    id: Handle,
}

impl VisaHandle {
    fn manager() -> Result<Self, String> {
        let visa = Visa::load()?;
        let mut id = 0;
        check("初始化 VISA", unsafe { (visa.open_rm)(&mut id) })?;
        Ok(Self { visa, id })
    }
}

impl Drop for VisaHandle {
    fn drop(&mut self) {
        unsafe { (self.visa.close)(self.id) };
    }
}

pub(super) fn resources() -> Result<Vec<String>, String> {
    let rm = VisaHandle::manager()?;
    let mut id = 0;
    let mut count = 0;
    let mut buffer = [0u8; BUFFER_SIZE];
    let status = unsafe {
        (rm.visa.find)(
            rm.id,
            c"USB?*INSTR".as_ptr(),
            &mut id,
            &mut count,
            buffer.as_mut_ptr().cast(),
        )
    };
    if status == RESOURCE_NOT_FOUND {
        return Ok(Vec::new());
    }
    check("枚举 USBTMC", status)?;
    let list = VisaHandle {
        visa: rm.visa.clone(),
        id,
    };
    let mut resources = Vec::new();
    for index in 0..count {
        if index > 0 {
            buffer.fill(0);
            check("读取 USBTMC 资源", unsafe {
                (rm.visa.next)(list.id, buffer.as_mut_ptr().cast())
            })?;
        }
        let length = buffer
            .iter()
            .position(|byte| *byte == 0)
            .unwrap_or(buffer.len());
        let name = String::from_utf8_lossy(&buffer[..length]);
        if super::is_usb_resource(&name) {
            resources.push(name.into_owned());
        }
    }
    resources.sort_unstable();
    resources.dedup();
    Ok(resources)
}

pub(super) struct UsbTmc {
    device: VisaHandle,
    last_write: Option<Instant>,
    // VISA closes child sessions when the resource manager closes. Drop device first.
    _manager: VisaHandle,
}

impl UsbTmc {
    pub(super) fn open(resource: &str) -> Result<Self, String> {
        let rm = VisaHandle::manager()?;
        let name = CString::new(resource).map_err(|_| "无效的 USBTMC 资源名".to_string())?;
        let mut id = 0;
        let timeout = IO_TIMEOUT.as_millis() as u32;
        check("打开 USBTMC 设备", unsafe {
            (rm.visa.open)(rm.id, name.as_ptr(), EXCLUSIVE_LOCK, timeout, &mut id)
        })?;
        let device = VisaHandle {
            visa: rm.visa.clone(),
            id,
        };
        check("设置 USBTMC 超时", unsafe {
            (rm.visa.set)(id, TIMEOUT_ATTRIBUTE, timeout as usize)
        })?;
        Ok(Self {
            device,
            last_write: None,
            _manager: rm,
        })
    }

    fn wait_for_command(&self) {
        if let Some(last_write) = self.last_write {
            let remaining = COMMAND_SETTLE.saturating_sub(last_write.elapsed());
            if !remaining.is_zero() {
                thread::sleep(remaining);
            }
        }
    }

    fn set_timeout(&self, milliseconds: usize) -> io::Result<()> {
        let session = &self.device;
        check("设置 USBTMC 超时", unsafe {
            (session.visa.set)(session.id, TIMEOUT_ATTRIBUTE, milliseconds)
        })
        .map_err(io::Error::other)
    }

    fn read_block(&self, block: &mut [u8]) -> (Status, usize) {
        let session = &self.device;
        let mut received = 0;
        let status = unsafe {
            (session.visa.read)(
                session.id,
                block.as_mut_ptr(),
                block.len() as u32,
                &mut received,
            )
        };
        (status, received as usize)
    }
}

impl Scpi for UsbTmc {
    fn send(&mut self, command: &str) -> io::Result<()> {
        self.wait_for_command();
        let line = format!("{command}\n");
        let mut sent = 0;
        let session = &self.device;
        check(command, unsafe {
            (session.visa.write)(session.id, line.as_ptr(), line.len() as u32, &mut sent)
        })
        .map_err(io::Error::other)?;
        self.last_write = Some(Instant::now());
        if sent as usize != line.len() {
            return Err(io::Error::new(
                io::ErrorKind::WriteZero,
                "USBTMC 指令发送不完整",
            ));
        }
        Ok(())
    }

    fn receive(&mut self) -> io::Result<String> {
        self.wait_for_command();
        let mut response = Vec::new();
        let mut block = [0u8; 1024];
        let (mut status, mut received) = self.read_block(&mut block);
        // The XDG can acknowledge an early read with an empty message while
        // its real reply is still pending. Read once more before writing again.
        if status >= 0
            && status != MAX_COUNT
            && received <= block.len()
            && block[..received]
                .iter()
                .all(|byte| byte.is_ascii_whitespace() || *byte == 0)
        {
            thread::sleep(COMMAND_SETTLE);
            self.set_timeout(LATE_REPLY_TIMEOUT_MS)?;
            (status, received) = self.read_block(&mut block);
            self.set_timeout(IO_TIMEOUT.as_millis() as usize)?;
            if status == TIMEOUT && received == 0 {
                return Ok(String::new());
            }
        }
        loop {
            check("读取 USBTMC 响应", status).map_err(io::Error::other)?;
            if received > block.len() || response.len() + received > MAX_REPLY {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    "USBTMC 响应过长",
                ));
            }
            response.extend_from_slice(&block[..received]);
            if status != MAX_COUNT || received == 0 {
                break;
            }
            (status, received) = self.read_block(&mut block);
        }
        Ok(String::from_utf8_lossy(&response).trim().to_string())
    }
}
