use std::collections::VecDeque;
use std::io;
#[cfg(any(windows, test))]
use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Condvar, Mutex, MutexGuard};

use nihonco_core::dto::AivisConfig;
use nihonco_core::{CoreError, CoreResult};

use super::cuda::{self, Backend};

#[cfg(windows)]
use std::ffi::OsString;
#[cfg(windows)]
use std::mem::{size_of, size_of_val};
#[cfg(windows)]
use std::os::windows::ffi::OsStrExt;
#[cfg(windows)]
use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
#[cfg(windows)]
use std::ptr::{null, null_mut};

#[cfg(windows)]
use windows_sys::Win32::Foundation::{
    DUPLICATE_SAME_ACCESS, DuplicateHandle, ERROR_FILE_NOT_FOUND, ERROR_SUCCESS, HANDLE,
    WAIT_OBJECT_0, WAIT_TIMEOUT,
};
#[cfg(windows)]
use windows_sys::Win32::System::JobObjects::{
    CreateJobObjectW, JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE, JOBOBJECT_BASIC_ACCOUNTING_INFORMATION,
    JOBOBJECT_EXTENDED_LIMIT_INFORMATION, JobObjectBasicAccountingInformation,
    JobObjectExtendedLimitInformation, QueryInformationJobObject, SetInformationJobObject,
    TerminateJobObject,
};
#[cfg(windows)]
use windows_sys::Win32::System::Registry::{
    HKEY_CURRENT_USER, REG_SZ, RegDeleteKeyValueW, RegSetKeyValueW,
};
#[cfg(windows)]
use windows_sys::Win32::System::Threading::{
    CREATE_NO_WINDOW, CREATE_UNICODE_ENVIRONMENT, CreateProcessW, DeleteProcThreadAttributeList,
    EXTENDED_STARTUPINFO_PRESENT, GetCurrentProcess, GetExitCodeProcess,
    InitializeProcThreadAttributeList, LPPROC_THREAD_ATTRIBUTE_LIST,
    PROC_THREAD_ATTRIBUTE_HANDLE_LIST, PROC_THREAD_ATTRIBUTE_JOB_LIST, PROCESS_INFORMATION,
    STARTF_USESTDHANDLES, STARTUPINFOEXW, UpdateProcThreadAttribute, WaitForSingleObject,
};

#[derive(Clone)]
pub(super) struct EngineLogs(Arc<(Mutex<EngineLogState>, Condvar)>);

impl Default for EngineLogs {
    fn default() -> Self {
        Self(Arc::new((
            Mutex::new(EngineLogState::default()),
            Condvar::new(),
        )))
    }
}

impl EngineLogs {
    pub(super) fn lock(&self) -> std::sync::LockResult<MutexGuard<'_, EngineLogState>> {
        self.0.0.lock()
    }

    fn notify_all(&self) {
        self.0.1.notify_all();
    }

    pub(super) fn wait_for_backend(&self, timeout: std::time::Duration) -> EngineLogState {
        let (lock, changed) = &*self.0;
        let state = lock.lock().unwrap_or_else(|error| error.into_inner());
        if state.backend.is_some() || state.cuda_error.is_some() || state.eof {
            return state.clone();
        }
        changed
            .wait_timeout_while(state, timeout, |state| {
                state.backend.is_none() && state.cuda_error.is_none() && !state.eof
            })
            .unwrap_or_else(|error| error.into_inner())
            .0
            .clone()
    }
}

#[derive(Clone, Default)]
pub(super) struct EngineLogState {
    pub(super) recent: VecDeque<String>,
    pub(super) backend: Option<Backend>,
    pub(super) cuda_error: Option<String>,
    pub(super) eof: bool,
}

impl EngineLogState {
    #[cfg(any(windows, test))]
    fn push(&mut self, line: &str) {
        let lower = line.to_ascii_lowercase();
        if lower.contains("using gpu (nvidia cuda)") {
            self.backend = Some(Backend::Cuda);
        } else if lower.contains("using gpu (directml)") {
            self.backend = Some(Backend::DirectMl);
        } else if lower.contains("using cpu for inference") || lower.contains("using cpu instead") {
            self.backend = Some(Backend::Cpu);
        }

        let cuda_library = ["cuda", "cudnn", "cublas", "cufft", "nvrtc"]
            .iter()
            .any(|name| lower.contains(name));
        let error = [
            "failed",
            "error:",
            "could not",
            "cannot",
            "not found",
            "missing",
            "unavailable",
            "[e:onnxruntime",
        ]
        .iter()
        .any(|word| lower.contains(word));
        if (cuda_library && error)
            || (lower.contains("falling back to") && lower.contains("cpuexecutionprovider"))
        {
            self.cuda_error.get_or_insert_with(|| line.into());
        }
        if self.recent.len() == 40 {
            self.recent.pop_front();
        }
        self.recent.push_back(line.into());
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct Launch {
    pub(super) directory: PathBuf,
    pub(super) port: u16,
    use_gpu: bool,
    http_proxy: Option<String>,
    pub(super) cuda_root: Option<PathBuf>,
    source: bool,
}

#[cfg(any(windows, test))]
pub(super) fn capture_logs(mut reader: impl Read, logs: &EngineLogs) {
    let mut chunk = [0; 4096];
    let mut line = Vec::new();
    let push_line = |line: &mut Vec<u8>| {
        let decoded = String::from_utf8_lossy(line);
        let text = decoded.trim();
        if !text.is_empty() {
            let mut state = logs.lock().unwrap();
            state.push(text);
            logs.notify_all();
        }
        line.clear();
    };
    loop {
        match reader.read(&mut chunk) {
            Ok(0) => break,
            Ok(count) => {
                for &byte in &chunk[..count] {
                    if matches!(byte, b'\r' | b'\n') {
                        push_line(&mut line);
                    } else if line.len() < chunk.len() {
                        line.push(byte);
                    }
                }
            }
            Err(error) if error.kind() == io::ErrorKind::Interrupted => continue,
            Err(_) => break,
        }
    }
    push_line(&mut line);
    let mut state = logs.lock().unwrap();
    state.eof = true;
    logs.notify_all();
}

impl Launch {
    pub(super) fn from_config(
        config: &AivisConfig,
        http_proxy: Option<String>,
    ) -> CoreResult<Self> {
        if config.port == 0 {
            return Err(CoreError::InvalidInput("AivisSpeech 端口须大于 0".into()));
        }
        let directory = config.engine_dir.as_deref().ok_or_else(|| {
            CoreError::InvalidInput("请先下载 AivisSpeech 便携版或选择引擎目录".into())
        })?;
        Ok(Self {
            directory: engine_directory(Path::new(directory))?,
            port: config.port,
            use_gpu: config.use_gpu,
            http_proxy,
            cuda_root: None,
            source: false,
        })
    }

    pub(super) fn for_cuda(
        config: &AivisConfig,
        http_proxy: Option<String>,
        user_data: Option<&Path>,
    ) -> CoreResult<Self> {
        if config.port == 0 {
            return Err(CoreError::InvalidInput("AivisSpeech 端口须大于 0".into()));
        }
        let directory = cuda::engine_directory(user_data, config)?;
        let source = !directory
            .join("run.exe")
            .metadata()
            .is_ok_and(|metadata| metadata.is_file() && metadata.len() > 0);
        Ok(Self {
            directory,
            port: config.port,
            use_gpu: true,
            http_proxy,
            cuda_root: Some(cuda::pack_path(user_data)?),
            source,
        })
    }

    #[cfg(windows)]
    pub(super) fn executable(&self) -> PathBuf {
        self.directory.join(if self.source {
            ".venv/Scripts/python.exe"
        } else {
            "run.exe"
        })
    }

    fn args(&self) -> Vec<String> {
        let mut args = vec![
            "--host".into(),
            "127.0.0.1".into(),
            "--port".into(),
            self.port.to_string(),
            "--output_log_utf8".into(),
        ];
        if self.use_gpu {
            args.push("--use_gpu".into());
        }
        args
    }
}

pub(crate) fn engine_directory(path: &Path) -> CoreResult<PathBuf> {
    for candidate in [
        path.to_path_buf(),
        path.join("Windows-x64"),
        path.join("AivisSpeech-Engine"),
    ] {
        if candidate.join("run.exe").is_file() {
            return Ok(candidate.canonicalize()?);
        }
    }
    Err(CoreError::InvalidInput(format!(
        "所选目录缺少 run.exe：{}",
        path.display()
    )))
}

#[cfg(windows)]
fn standard_win32_path(path: &Path) -> Option<Vec<u16>> {
    const SEPARATOR: u16 = b'\\' as u16;
    const VERBATIM: &[u16] = &[b'\\' as u16, b'\\' as u16, b'?' as u16, SEPARATOR];
    let wide: Vec<_> = path.as_os_str().encode_wide().collect();
    let verbatim_unc: Vec<_> = r"\\?\UNC\".encode_utf16().collect();
    let ordinary = if let Some(tail) = wide.strip_prefix(verbatim_unc.as_slice()) {
        [SEPARATOR, SEPARATOR]
            .into_iter()
            .chain(tail.iter().copied())
            .collect()
    } else if let Some(tail) = wide.strip_prefix(VERBATIM) {
        tail.to_vec()
    } else {
        wide
    };
    if ordinary.len() >= 260 {
        return None;
    }
    let (tail, unc) = match ordinary.as_slice() {
        [SEPARATOR, SEPARATOR, tail @ ..] => (tail, true),
        [drive, colon, SEPARATOR, tail @ ..]
            if u8::try_from(*drive).is_ok_and(|drive| drive.is_ascii_alphabetic())
                && *colon == b':' as u16 =>
        {
            (tail, false)
        }
        _ => return None,
    };
    let mut segments = tail.split(|unit| *unit == SEPARATOR);
    if unc && segments.clone().nth(2).is_none() {
        return None;
    }
    if !segments.all(standard_win32_segment) {
        return None;
    }
    Some(ordinary)
}

#[cfg(windows)]
fn standard_win32_segment(segment: &[u16]) -> bool {
    let Some(&last) = segment.last() else {
        return false;
    };
    if last == b'.' as u16 || last == b' ' as u16 {
        return false;
    }
    if segment
        .iter()
        .any(|&unit| unit < 32 || (unit < 128 && b"\"*/:<>?|".contains(&(unit as u8))))
    {
        return false;
    }
    // Ordinary Win32 paths interpret reserved DOS names as devices, even with an extension.
    let stem = segment
        .split(|unit| *unit == b'.' as u16)
        .next()
        .unwrap_or_default();
    let name = String::from_utf16_lossy(stem)
        .trim_end_matches(' ')
        .to_ascii_uppercase();
    if matches!(
        name.as_str(),
        "CON" | "PRN" | "AUX" | "NUL" | "CONIN$" | "CONOUT$"
    ) {
        return false;
    }
    !name
        .strip_prefix("COM")
        .or_else(|| name.strip_prefix("LPT"))
        .is_some_and(|number| {
            matches!(
                number,
                "1" | "2" | "3" | "4" | "5" | "6" | "7" | "8" | "9" | "¹" | "²" | "³"
            )
        })
}

// This same NUL-terminated path is used for DXGI's registry lookup and CreateProcessW.
#[cfg(windows)]
fn executable_path(executable: &Path) -> Vec<u16> {
    let executable = executable
        .canonicalize()
        .unwrap_or_else(|_| executable.to_path_buf());
    let mut path = standard_win32_path(&executable)
        .unwrap_or_else(|| executable.as_os_str().encode_wide().collect());
    path.push(0);
    path
}

#[cfg(windows)]
pub(super) fn set_gpu_preference(executable: &Path, high_performance: bool) {
    write_gpu_preference(&executable_path(executable), high_performance);
}

#[cfg(windows)]
fn write_gpu_preference(name: &[u16], high_performance: bool) {
    let key: Vec<_> = r"Software\Microsoft\DirectX\UserGpuPreferences"
        .encode_utf16()
        .chain([0])
        .collect();
    let preference: Vec<_> = "GpuPreference=2;".encode_utf16().chain([0]).collect();
    // SAFETY: All strings include the terminating NUL and the data size is in bytes.
    let status = unsafe {
        if high_performance {
            RegSetKeyValueW(
                HKEY_CURRENT_USER,
                key.as_ptr(),
                name.as_ptr(),
                REG_SZ,
                preference.as_ptr().cast(),
                (preference.len() * size_of::<u16>()) as u32,
            )
        } else {
            RegDeleteKeyValueW(HKEY_CURRENT_USER, key.as_ptr(), name.as_ptr())
        }
    };
    if status != ERROR_SUCCESS && (high_performance || status != ERROR_FILE_NOT_FOUND) {
        tracing::warn!(status, path = %String::from_utf16_lossy(&name[..name.len() - 1]), "无法更新 AivisSpeech GPU 首选项");
    }
}

#[cfg(windows)]
fn environment(http_proxy: Option<&str>, cuda_root: Option<&Path>) -> io::Result<Vec<u16>> {
    let mut variables: Vec<_> = std::env::vars_os().collect();
    let mut set = |name: &str, value: &std::ffi::OsStr| {
        variables.retain(|(key, _)| !key.eq_ignore_ascii_case(name));
        variables.push((OsString::from(name), value.to_owned()));
    };
    set("HF_ENDPOINT", "https://hf-mirror.com".as_ref());
    set("HF_HUB_DISABLE_SYMLINKS_WARNING", "1".as_ref());
    set("NO_PROXY", "127.0.0.1,localhost,::1".as_ref());
    set("PYTHONUNBUFFERED", "1".as_ref());
    set("PYTHONIOENCODING", "utf-8".as_ref());
    if let Some(proxy) = http_proxy
        .map(str::trim)
        .filter(|proxy| !proxy.is_empty() && !proxy.contains('\0'))
    {
        set("HTTP_PROXY", proxy.as_ref());
        set("HTTPS_PROXY", proxy.as_ref());
    }
    if let Some(root) = cuda_root {
        use nihonco_core::assets::{CUDA_BIN_DIR, CUDA_ORT_DIR};
        let inherited = std::env::var_os("PATH");
        let paths = [root.join(CUDA_BIN_DIR), root.join(CUDA_ORT_DIR)]
            .into_iter()
            .chain(
                inherited
                    .as_ref()
                    .into_iter()
                    .flat_map(std::env::split_paths),
            );
        let path = std::env::join_paths(paths).map_err(io::Error::other)?;
        set("PATH", &path);
        set("NIHONCO_AIVIS_CUDA_ROOT", root.as_os_str());
    }
    variables.sort_by_cached_key(|(key, _)| key.to_string_lossy().to_uppercase());
    let mut block = Vec::new();
    for (name, value) in variables {
        block.extend(
            name.encode_wide()
                .chain([b'=' as u16])
                .chain(value.encode_wide())
                .chain([0]),
        );
    }
    block.push(0);
    Ok(block)
}

// CPython 3.13 uses explicit DLL directories when importing extensions.
// AivisSpeech source checkouts default to the separate -Dev data directory.
#[cfg(windows)]
const CUDA_PYTHON_BOOTSTRAP: &str = concat!(
    "import os, pathlib, runpy, sys; ",
    "root = pathlib.Path(os.environ['NIHONCO_AIVIS_CUDA_ROOT']); ",
    "dll_dirs = [os.add_dll_directory(str(root / d)) for d in ('bin', 'onnxruntime/capi')]; ",
    "sys.path.insert(0, str(root)); ",
    "from platformdirs import user_data_dir; ",
    "from voicevox_engine.utility import path_utility; ",
    "path_utility.get_save_dir = lambda: pathlib.Path(user_data_dir('AivisSpeech-Engine', appauthor=False, roaming=True)); ",
    "runpy.run_path('run.py', run_name='__main__')",
);

#[cfg(windows)]
fn inheritable(handle: &impl AsRawHandle) -> io::Result<OwnedHandle> {
    let mut duplicate = null_mut();
    // SAFETY: The handle is live and DuplicateHandle writes one owned handle on success.
    unsafe {
        let current = GetCurrentProcess();
        if DuplicateHandle(
            current,
            handle.as_raw_handle(),
            current,
            &mut duplicate,
            0,
            1,
            DUPLICATE_SAME_ACCESS,
        ) == 0
        {
            return Err(io::Error::last_os_error());
        }
        Ok(OwnedHandle::from_raw_handle(duplicate))
    }
}

#[cfg(windows)]
struct Attributes {
    list: LPPROC_THREAD_ATTRIBUTE_LIST,
    // Aligned storage owned by this attribute list.
    _storage: Vec<usize>,
}

#[cfg(windows)]
impl Attributes {
    fn new() -> io::Result<Self> {
        let mut bytes = 0;
        // SAFETY: The null first call only queries the required buffer size.
        unsafe { InitializeProcThreadAttributeList(null_mut(), 2, 0, &mut bytes) };
        let mut storage = vec![0usize; bytes.div_ceil(size_of::<usize>())];
        let list = storage.as_mut_ptr().cast();
        // SAFETY: Storage is aligned, writable and sized by the preceding query.
        if unsafe { InitializeProcThreadAttributeList(list, 2, 0, &mut bytes) } == 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(Self {
            list,
            _storage: storage,
        })
    }

    // Attribute data and its handles must outlive the list.
    unsafe fn set(&self, attribute: u32, handles: &[HANDLE]) -> io::Result<()> {
        if unsafe {
            UpdateProcThreadAttribute(
                self.list,
                0,
                attribute as usize,
                handles.as_ptr().cast(),
                size_of_val(handles),
                null_mut(),
                null(),
            )
        } == 0
        {
            return Err(io::Error::last_os_error());
        }
        Ok(())
    }
}

#[cfg(windows)]
impl Drop for Attributes {
    fn drop(&mut self) {
        // SAFETY: The list is initialized and the backing storage is still live.
        unsafe { DeleteProcThreadAttributeList(self.list) };
    }
}

#[cfg(windows)]
pub(super) struct EngineProcess {
    job: Option<OwnedHandle>,
    process: OwnedHandle,
}

#[cfg(windows)]
impl EngineProcess {
    pub(super) fn spawn(launch: &Launch, logs: EngineLogs) -> io::Result<Self> {
        let application = executable_path(&launch.executable());
        if launch.cuda_root.is_none() {
            write_gpu_preference(&application, launch.use_gpu);
        }
        let mut args = launch.args().join(" ");
        if launch.source {
            args = format!("-B -c \"{CUDA_PYTHON_BOOTSTRAP}\" {args}");
        }
        Self::spawn_exe(
            &application,
            &launch.directory,
            &args,
            environment(launch.http_proxy.as_deref(), launch.cuda_root.as_deref())?,
            logs,
        )
    }

    fn spawn_exe(
        application: &[u16],
        directory: &Path,
        args: &str,
        env: Vec<u16>,
        logs: EngineLogs,
    ) -> io::Result<Self> {
        // SAFETY: Null security attributes create a non-inheritable handle.
        let handle = unsafe { CreateJobObjectW(null(), null()) };
        if handle.is_null() {
            return Err(io::Error::last_os_error());
        }
        // SAFETY: CreateJobObjectW returned a new non-null handle that we own.
        let job = unsafe { OwnedHandle::from_raw_handle(handle) };
        let mut limits = JOBOBJECT_EXTENDED_LIMIT_INFORMATION::default();
        limits.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
        // SAFETY: limits has the layout required by JobObjectExtendedLimitInformation.
        if unsafe {
            SetInformationJobObject(
                handle,
                JobObjectExtendedLimitInformation,
                (&limits as *const JOBOBJECT_EXTENDED_LIMIT_INFORMATION).cast(),
                size_of_val(&limits) as u32,
            )
        } == 0
        {
            return Err(io::Error::last_os_error());
        }
        let (reader, writer) = io::pipe()?;
        let output = inheritable(&writer)?;
        drop(writer);
        let input = inheritable(&std::fs::File::open("NUL")?)?;
        let jobs = [handle];
        let stdio = [input.as_raw_handle(), output.as_raw_handle()];
        let attributes = Attributes::new()?;
        // SAFETY: The arrays and their handles outlive the attribute list.
        unsafe {
            attributes.set(PROC_THREAD_ATTRIBUTE_JOB_LIST, &jobs)?;
            attributes.set(PROC_THREAD_ATTRIBUTE_HANDLE_LIST, &stdio)?;
        }

        // Build argv[0] from the same UTF-16 path as lpApplicationName. The remaining arguments are generated
        // from the TCP port, fixed flags, and the optional fixed Python bootstrap.
        let mut command = vec![b'"' as u16];
        command.extend_from_slice(&application[..application.len() - 1]);
        command.extend("\" ".encode_utf16().chain(args.encode_utf16()).chain([0]));
        let directory: Vec<u16> = directory.as_os_str().encode_wide().chain([0]).collect();
        let mut info = PROCESS_INFORMATION::default();
        let mut startup = STARTUPINFOEXW::default();
        startup.StartupInfo.cb = size_of::<STARTUPINFOEXW>() as u32;
        startup.StartupInfo.dwFlags = STARTF_USESTDHANDLES;
        startup.StartupInfo.hStdInput = stdio[0];
        startup.StartupInfo.hStdOutput = stdio[1];
        startup.StartupInfo.hStdError = stdio[1];
        startup.lpAttributeList = attributes.list;
        // SAFETY: All input buffers are NUL-terminated, the command buffer is writable, and
        // the attribute list and output structure remain valid for the call.
        if unsafe {
            CreateProcessW(
                application.as_ptr(),
                command.as_mut_ptr(),
                null(),
                null(),
                1,
                CREATE_NO_WINDOW | CREATE_UNICODE_ENVIRONMENT | EXTENDED_STARTUPINFO_PRESENT,
                env.as_ptr().cast(),
                directory.as_ptr(),
                &startup.StartupInfo,
                &mut info,
            )
        } == 0
        {
            return Err(io::Error::last_os_error());
        }
        // SAFETY: Both handles are returned to the caller by a successful CreateProcessW.
        let engine = unsafe {
            drop(OwnedHandle::from_raw_handle(info.hThread));
            Self {
                job: Some(job),
                process: OwnedHandle::from_raw_handle(info.hProcess),
            }
        };
        drop(attributes);
        drop(output);
        std::thread::Builder::new()
            .name("aivis-engine-logs".into())
            .spawn(move || capture_logs(reader, &logs))?;
        Ok(engine)
    }

    pub(super) fn terminate_and_wait(&self) -> io::Result<()> {
        let Some(job) = self.job.as_ref() else {
            return Ok(());
        };
        let job = job.as_raw_handle();
        // SAFETY: The job is still owned and terminating it includes all descendants.
        if unsafe { TerminateJobObject(job, 1) } == 0 {
            return Err(io::Error::last_os_error());
        }
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
        loop {
            let mut accounting = JOBOBJECT_BASIC_ACCOUNTING_INFORMATION::default();
            // SAFETY: The output buffer has the layout and length for this information class.
            if unsafe {
                QueryInformationJobObject(
                    job,
                    JobObjectBasicAccountingInformation,
                    (&mut accounting as *mut JOBOBJECT_BASIC_ACCOUNTING_INFORMATION).cast(),
                    size_of_val(&accounting) as u32,
                    null_mut(),
                )
            } == 0
            {
                return Err(io::Error::last_os_error());
            }
            if accounting.ActiveProcesses == 0 {
                return Ok(());
            }
            if std::time::Instant::now() >= deadline {
                return Err(io::Error::new(
                    io::ErrorKind::TimedOut,
                    "AivisSpeech 进程仍未退出",
                ));
            }
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
    }

    pub(super) fn exit_code(&self) -> io::Result<Option<u32>> {
        // SAFETY: The owned process handle has SYNCHRONIZE and query rights.
        match unsafe { WaitForSingleObject(self.process.as_raw_handle(), 0) } {
            WAIT_TIMEOUT => Ok(None),
            WAIT_OBJECT_0 => {
                let mut code = 0;
                // SAFETY: The returned exit code is stored in a valid u32.
                if unsafe { GetExitCodeProcess(self.process.as_raw_handle(), &mut code) } == 0 {
                    return Err(io::Error::last_os_error());
                }
                Ok(Some(code))
            }
            _ => Err(io::Error::last_os_error()),
        }
    }
}

#[cfg(windows)]
impl Drop for EngineProcess {
    fn drop(&mut self) {
        // Wait for descendants as well as the root process before releasing the job.
        let _ = self.terminate_and_wait();
        drop(self.job.take());
        // SAFETY: The process handle remains owned throughout the bounded wait.
        unsafe { WaitForSingleObject(self.process.as_raw_handle(), 2000) };
    }
}

#[cfg(not(windows))]
pub(super) struct EngineProcess;

#[cfg(not(windows))]
impl EngineProcess {
    pub(super) fn spawn(launch: &Launch, _logs: EngineLogs) -> io::Result<Self> {
        let _ = launch.args();
        Err(io::Error::new(
            io::ErrorKind::Unsupported,
            "AivisSpeech 便携版托管需要 Windows",
        ))
    }

    pub(super) fn exit_code(&self) -> io::Result<Option<u32>> {
        Ok(None)
    }

    pub(super) fn terminate_and_wait(&self) -> io::Result<()> {
        Ok(())
    }
}

#[cfg(all(windows, test))]
mod tests {
    use super::*;

    #[test]
    fn gpu_registry_and_create_process_share_standard_windows_paths() {
        for (input, expected) in [
            (
                r"\\?\C:\Users\test\aivis-engine\1.3.1\run.exe",
                r"C:\Users\test\aivis-engine\1.3.1\run.exe",
            ),
            (r"\\?\UNC\server\share\run.exe", r"\\server\share\run.exe"),
        ] {
            let value = executable_path(Path::new(input));
            assert_eq!(value.last(), Some(&0));
            assert_eq!(
                String::from_utf16(&value[..value.len() - 1]).unwrap(),
                expected
            );
        }
    }

    #[test]
    fn executable_path_keeps_verbatim_paths_that_win32_would_change() {
        let long = format!(r"\\?\C:\{}\run.exe", "x".repeat(249));
        for input in [
            long.as_str(),
            r"\\?\C:\aivis \run.exe",
            r"\\?\C:\aivis\run.exe.",
            r"\\?\C:\aivis\run.exe ",
            r"\\?\C:\aivis\.\run.exe",
            r"\\?\C:\aivis\..\run.exe",
            r"\\?\C:\aivis\NUL.exe",
        ] {
            let path = Path::new(input);
            assert!(standard_win32_path(path).is_none(), "{input}");
            assert_eq!(
                executable_path(path),
                input.encode_utf16().chain([0]).collect::<Vec<_>>()
            );
        }
    }

    #[test]
    fn closing_the_job_terminates_a_live_windows_process() {
        let directory = std::env::current_exe().unwrap();
        let logs = EngineLogs::default();
        let child = EngineProcess::spawn_exe(
            &executable_path(&directory),
            directory.parent().unwrap(),
            "--nocapture --ignored --exact aivis_runtime::process::tests::job_child",
            environment(Some("http://127.0.0.1:3128"), None).unwrap(),
            logs.clone(),
        )
        .unwrap();
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        loop {
            let logs = logs.lock().unwrap();
            let lines = &logs.recent;
            // stdout and stderr are read independently, so either line may arrive first.
            if lines.iter().any(|line| line == "stderr: 启动中")
                && lines.iter().any(|line| line == "stdout: 代理已设置")
            {
                break;
            }
            assert!(
                std::time::Instant::now() < deadline,
                "child logs: {lines:?}"
            );
            drop(logs);
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
        assert_eq!(child.exit_code().unwrap(), None);
        let process = child.process.try_clone().unwrap();
        let root = tempfile::tempdir().unwrap();
        let pending = root.path().join("unverified");
        std::fs::create_dir(&pending).unwrap();
        std::fs::write(pending.join("run.exe"), b"inert").unwrap();
        let runtime = Arc::new(super::super::AivisRuntime::new(
            root.path().join("proofs"),
            None,
            None,
        ));
        let config = AivisConfig {
            engine_dir: Some(pending.display().to_string()),
            ..Default::default()
        };
        let mut previous = Launch::from_config(&config, None).unwrap();
        previous.directory = directory.parent().unwrap().to_owned();
        {
            let mut state = runtime.process();
            state.child = Some((previous, child));
            state.ready("fixture".into());
        }
        let status = runtime.start(&config, None);
        assert!(
            status.phase == super::super::AivisPhase::Running
                && status.message.unwrap().contains("来源待核")
        );
        assert_eq!(
            runtime
                .process()
                .child
                .as_ref()
                .unwrap()
                .1
                .exit_code()
                .unwrap(),
            None
        );
        runtime.stop();
        // SAFETY: process is an owned duplicate, valid after EngineProcess is dropped.
        assert_eq!(
            unsafe { WaitForSingleObject(process.as_raw_handle(), 1000) },
            WAIT_OBJECT_0
        );
    }

    #[test]
    fn managed_cuda_path_is_prepended_only_to_the_cuda_environment() {
        let inherited = std::env::var_os("PATH");
        let root = Path::new(r"C:\Test CUDA");
        let cuda_env = String::from_utf16_lossy(&environment(None, Some(root)).unwrap());
        let directml_env = String::from_utf16_lossy(&environment(None, None).unwrap());
        let entry = cuda_env
            .split('\0')
            .find(|entry| entry.starts_with("PATH="))
            .unwrap();
        let paths = std::env::split_paths(&entry[5..]).collect::<Vec<_>>();
        assert_eq!(paths[0], root.join("bin"));
        assert_eq!(paths[1], root.join("onnxruntime/capi"));
        assert!(!directml_env.contains(r"C:\Test CUDA"));
        assert_eq!(std::env::var_os("PATH"), inherited);
    }

    #[test]
    fn cuda_failure_survives_rotation_of_recent_logs() {
        let logs = EngineLogs::default();
        capture_logs(
            "Using GPU (NVIDIA CUDA) for inference.\nCould not locate nvrtc64_120_0.dll.\n"
                .bytes()
                .chain("log\n".repeat(50).bytes())
                .collect::<Vec<_>>()
                .as_slice(),
            &logs,
        );
        let logs = logs.lock().unwrap();
        assert_eq!(logs.backend, Some(Backend::Cuda));
        assert!(
            logs.cuda_error
                .as_deref()
                .unwrap()
                .contains("nvrtc64_120_0.dll")
        );
        assert!(logs.recent.iter().all(|line| line == "log"));
    }

    #[test]
    #[ignore = "subprocess fixture for closing_the_job_terminates_a_live_windows_process"]
    fn job_child() {
        assert_eq!(
            std::env::var("HF_ENDPOINT").unwrap(),
            "https://hf-mirror.com"
        );
        assert_eq!(
            std::env::var("HF_HUB_DISABLE_SYMLINKS_WARNING").unwrap(),
            "1"
        );
        assert_eq!(
            std::env::var("NO_PROXY").unwrap(),
            "127.0.0.1,localhost,::1"
        );
        for key in ["HTTP_PROXY", "HTTPS_PROXY"] {
            assert_eq!(std::env::var(key).unwrap(), "http://127.0.0.1:3128");
        }
        // The test harness may leave its progress prefix on the current stdout line.
        println!("\nstdout: 代理已设置");
        eprintln!("stderr: 启动中");
        std::thread::sleep(std::time::Duration::from_secs(30));
    }
}

#[cfg(test)]
mod launch_tests {
    use std::fs;

    use super::*;

    #[test]
    fn waits_for_asynchronous_cuda_backend_and_exits_early_on_cpu_or_error() {
        let logs = EngineLogs::default();
        let writer = logs.clone();
        let thread = std::thread::spawn(move || {
            std::thread::sleep(std::time::Duration::from_millis(30));
            let mut state = writer.lock().unwrap();
            state.push("Using GPU (NVIDIA CUDA) for inference");
            writer.notify_all();
        });
        assert_eq!(
            logs.wait_for_backend(std::time::Duration::from_secs(1))
                .backend,
            Some(Backend::Cuda)
        );
        thread.join().unwrap();

        for line in ["Using CPU for inference", "Could not load cuDNN"] {
            let logs = EngineLogs::default();
            let writer = logs.clone();
            let line = line.to_owned();
            let thread = std::thread::spawn(move || {
                let mut state = writer.lock().unwrap();
                state.push(&line);
                writer.notify_all();
            });
            let started = std::time::Instant::now();
            let state = logs.wait_for_backend(std::time::Duration::from_secs(1));
            assert!(started.elapsed() < std::time::Duration::from_millis(500));
            assert!(state.backend.is_some() || state.cuda_error.is_some());
            thread.join().unwrap();
        }
    }

    #[test]
    fn constructs_loopback_launch_arguments_with_optional_gpu() {
        let mut launch = Launch {
            directory: PathBuf::new(),
            port: 10103,
            use_gpu: false,
            cuda_root: None,
            source: false,
            http_proxy: None,
        };
        assert_eq!(
            launch.args(),
            [
                "--host",
                "127.0.0.1",
                "--port",
                "10103",
                "--output_log_utf8"
            ]
        );
        launch.use_gpu = true;
        assert_eq!(
            launch.args(),
            [
                "--host",
                "127.0.0.1",
                "--port",
                "10103",
                "--output_log_utf8",
                "--use_gpu"
            ]
        );
    }

    #[test]
    fn detects_run_exe_in_the_selected_directory_or_its_engine_folder() {
        let root = tempfile::tempdir().unwrap();
        assert!(engine_directory(root.path()).is_err());
        for name in ["Windows-x64", "AivisSpeech-Engine"] {
            let parent = root.path().join(format!("parent-{name}"));
            let nested = parent.join(name);
            fs::create_dir_all(&nested).unwrap();
            fs::write(nested.join("run.exe"), []).unwrap();
            let expected = nested.canonicalize().unwrap();
            assert_eq!(engine_directory(&parent).unwrap(), expected);
            assert_eq!(engine_directory(&nested).unwrap(), expected);
        }
    }
}
