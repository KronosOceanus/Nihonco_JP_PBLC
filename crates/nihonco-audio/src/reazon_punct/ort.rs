//! Small owned wrapper for the CPU inference calls on the sherpa-bundled ONNX Runtime.
use std::ffi::c_void;
use std::path::Path;
use std::ptr::{self, NonNull};

use libloading::Library;
use ort_sys::{
    ONNXTensorElementDataType as Element, OrtAllocatorType, OrtApi, OrtApiBase, OrtEnv,
    OrtLoggingLevel, OrtMemType, OrtMemoryInfo, OrtSession, OrtStatusPtr, OrtValue,
    ORT_API_VERSION,
};

struct Handle<T> {
    ptr: NonNull<T>,
    release: unsafe extern "system" fn(*mut T),
}

impl<T> Drop for Handle<T> {
    fn drop(&mut self) {
        // SAFETY: Each handle owns a unique ORT reference and the DLL outlives it.
        unsafe { (self.release)(self.ptr.as_ptr()) }
    }
}

pub(super) struct Session {
    session: Handle<OrtSession>,
    memory: Handle<OrtMemoryInfo>,
    _environment: Handle<OrtEnv>,
    api: &'static OrtApi,
    _library: Library,
}

// SAFETY: ONNX Runtime supports running sessions from other threads. The
// owning PunctuationModel serializes access and the handles stay live until drop.
unsafe impl Send for Session {}

impl Session {
    pub(super) fn load(dll: &Path, model: &Path) -> Option<Self> {
        let bytes = std::fs::read(model).ok()?;
        // SAFETY: Use the trusted sherpa DLL by its installed path. Keep the
        // library loaded until every ORT handle (including the environment) drops.
        unsafe {
            let library = crate::asr_reazon::load_dll(dll).ok()?;
            let get_api = library
                .get::<unsafe extern "system" fn() -> *const OrtApiBase>(b"OrtGetApiBase\0")
                .ok()?;
            let base = get_api().as_ref()?;
            let api = (base.GetApi)(ORT_API_VERSION).as_ref()?;
            let environment = receive(api, api.ReleaseEnv, |out| {
                (api.CreateEnv)(
                    OrtLoggingLevel::ORT_LOGGING_LEVEL_FATAL,
                    c"nihonco-punctuation".as_ptr(),
                    out,
                )
            })?;
            status(api, (api.DisableTelemetryEvents)(environment.ptr.as_ptr()))?;
            let options = receive(api, api.ReleaseSessionOptions, |out| {
                (api.CreateSessionOptions)(out)
            })?;
            status(api, (api.SetIntraOpNumThreads)(options.ptr.as_ptr(), 2))?;
            let session = receive(api, api.ReleaseSession, |out| {
                (api.CreateSessionFromArray)(
                    environment.ptr.as_ptr(),
                    bytes.as_ptr().cast(),
                    bytes.len(),
                    options.ptr.as_ptr(),
                    out,
                )
            })?;
            let memory = receive(api, api.ReleaseMemoryInfo, |out| {
                (api.CreateCpuMemoryInfo)(
                    OrtAllocatorType::OrtArenaAllocator,
                    OrtMemType::OrtMemTypeDefault,
                    out,
                )
            })?;
            Some(Self {
                session,
                memory,
                _environment: environment,
                api,
                _library: library,
            })
        }
    }

    pub(super) fn logits(&self, ids: &mut [i64], mask: &mut [i64]) -> Option<Vec<[f32; 5]>> {
        let api = self.api;
        let expected = [1, ids.len() as i64, 5];
        if ids.is_empty() || ids.len() != mask.len() {
            return None;
        }
        // SAFETY: Inputs outlive Run and their ORT handles. The typed output is
        // copied while the output handle is live and only after validating shape and type.
        unsafe {
            let ids = self.input(ids)?;
            let mask = self.input(mask)?;
            let inputs = [
                ids.ptr.as_ptr().cast_const(),
                mask.ptr.as_ptr().cast_const(),
            ];
            let names = [c"input_ids".as_ptr(), c"attention_mask".as_ptr()];
            let output = receive(api, api.ReleaseValue, |out| {
                (api.Run)(
                    self.session.ptr.as_ptr(),
                    ptr::null(),
                    names.as_ptr(),
                    inputs.as_ptr(),
                    inputs.len(),
                    [c"logits".as_ptr()].as_ptr(),
                    1,
                    out,
                )
            })?;
            let info = receive(api, api.ReleaseTensorTypeAndShapeInfo, |out| {
                (api.GetTensorTypeAndShape)(output.ptr.as_ptr(), out)
            })?;
            let mut rank = 0;
            let mut kind = Element::ONNX_TENSOR_ELEMENT_DATA_TYPE_UNDEFINED;
            status(api, (api.GetDimensionsCount)(info.ptr.as_ptr(), &mut rank))?;
            status(
                api,
                (api.GetTensorElementType)(info.ptr.as_ptr(), &mut kind),
            )?;
            if rank != expected.len() || kind != Element::ONNX_TENSOR_ELEMENT_DATA_TYPE_FLOAT {
                return None;
            }
            let mut dimensions = [0; 3];
            status(
                api,
                (api.GetDimensions)(info.ptr.as_ptr(), dimensions.as_mut_ptr(), rank),
            )?;
            if dimensions != expected {
                return None;
            }
            let mut data: *mut c_void = ptr::null_mut();
            status(
                api,
                (api.GetTensorMutableData)(output.ptr.as_ptr(), &mut data),
            )?;
            let data = NonNull::new(data.cast::<[f32; 5]>())?;
            Some(std::slice::from_raw_parts(data.as_ptr(), expected[1] as usize).to_vec())
        }
    }

    // The caller must keep values exclusively borrowed until the returned tensor drops.
    unsafe fn input(&self, values: &mut [i64]) -> Option<Handle<OrtValue>> {
        let shape = [1, values.len() as i64];
        receive(self.api, self.api.ReleaseValue, |out| {
            (self.api.CreateTensorWithDataAsOrtValue)(
                self.memory.ptr.as_ptr(),
                values.as_mut_ptr().cast(),
                std::mem::size_of_val(values),
                shape.as_ptr(),
                shape.len(),
                Element::ONNX_TENSOR_ELEMENT_DATA_TYPE_INT64,
                out,
            )
        })
    }
}

// The issuer and destructor must identify the same ORT handle type.
unsafe fn receive<T>(
    api: &OrtApi,
    release: unsafe extern "system" fn(*mut T),
    create: impl FnOnce(*mut *mut T) -> OrtStatusPtr,
) -> Option<Handle<T>> {
    let mut out = ptr::null_mut();
    status(api, create(&mut out))?;
    Some(Handle {
        ptr: NonNull::new(out)?,
        release,
    })
}

unsafe fn status(api: &OrtApi, status: OrtStatusPtr) -> Option<()> {
    if status.0.is_null() {
        Some(())
    } else {
        (api.ReleaseStatus)(status.0);
        None
    }
}
