//! Narrow binding to the Win64 b13171 C ABI. The archive *and* individual
//! binaries are hash-pinned in assets.json. Do not use other llama.cpp builds
//! with these by-value parameter structs (llama.h, mtmd.h, mtmd-helper.h).
use crate::locale::tr;
use crate::message;
use anyhow::{Context, Result, ensure};
use libloading::Library;
use std::{
    ffi::{c_char, c_void},
    path::Path,
    ptr,
    sync::OnceLock,
};
pub type Ptr = *mut c_void;
type Str = *const c_char;
type Log = unsafe extern "C" fn(i32, Str, Ptr);

#[repr(C)]
pub struct ModelParams {
    pub devices: *mut Ptr,
    tensor_overrides: Ptr,
    pub n_gpu_layers: i32,
    pub split_mode: i32,
    load_mode: i32,
    lazy_mode: i32,
    main_gpu: i32,
    tensor_split: *const f32,
    progress: Ptr,
    userdata: Ptr,
    overrides: Ptr,
    flags: [u8; 6],
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct ContextParams {
    pub n_ctx: u32,
    pub n_batch: u32,
    pub n_ubatch: u32,
    pub n_seq_max: u32,
    n_rs_seq: u32,
    n_outputs_max: u32,
    n_outputs_max_per_seq: u32,
    pub n_threads: i32,
    pub n_threads_batch: i32,
    ctx_type: i32,
    rope_scaling: i32,
    pooling: i32,
    attention: i32,
    flash_attention: i32,
    rope_and_yarn: [f32; 6],
    yarn_orig_ctx: u32,
    cb_eval: Ptr,
    cb_eval_data: Ptr,
    type_k: i32,
    type_v: i32,
    moe_cache: usize,
    moe_cpu_share: f32,
    abort_callback: Ptr,
    abort_data: Ptr,
    embeddings: bool,
    pub offload_kqv: bool,
    no_perf: bool,
    pub op_offload: bool,
    swa_full: bool,
    kv_unified: bool,
    samplers: Ptr,
    n_samplers: usize,
    other: Ptr,
}

#[repr(C)]
pub struct VisionParams {
    pub use_gpu: bool,
    pub device: Ptr,
    pub print_timings: bool,
    pub n_threads: i32,
    image_marker: Str,
    media_marker: Str,
    flash_attention: i32,
    pub warmup: bool,
    image_min_tokens: i32,
    pub image_max_tokens: i32,
    cb_eval: Ptr,
    cb_eval_data: Ptr,
    batch_max_tokens: i32,
    progress: Ptr,
    userdata: Ptr,
}

#[repr(C)]
pub struct InputText {
    pub text: Str,
    pub text_len: usize,
    pub add_special: bool,
    pub parse_special: bool,
}

const _: () = {
    assert!(size_of::<ModelParams>() == 80);
    assert!(size_of::<ContextParams>() == 176);
    assert!(size_of::<VisionParams>() == 96);
    assert!(size_of::<InputText>() == 24);
};

// Keep libraries alive for the lifetime of the process. ggml owns a global
// backend registry, so unloading a binary while its devices exist is unsound.
macro_rules! bindings {
    ($($lib:ident: $file:literal => { $($f:ident ($($arg:ty),*) $(-> $ret:ty)?;)* })*) => {
        pub struct Api {
            $($(pub $f: unsafe extern "C" fn($($arg),*) $(-> $ret)?,)*)*
            _libraries: Vec<Library>,
            gpu_loaded: OnceLock<Result<Library, String>>,
        }

        impl Api {
            fn open(dir: &Path) -> Result<Self> {
                let omp = load(&dir.join("libomp.dll"))?;
                $(let $lib = load(&dir.join($file))?;)*
                // SAFETY: signatures and by-value layouts above match the pinned
                // b13171 headers, and each symbol's library is retained in Api.
                let mut api = unsafe { Self {
                    $($($f: *$lib.get(concat!(stringify!($f),"\0").as_bytes()).context(stringify!($f))?,)*)*
                    _libraries: vec![omp,$($lib),*],
                    gpu_loaded: OnceLock::new(),
                }};
                api.init_cpu(dir)?;
                Ok(api)
            }
        }
    }
}

bindings! {
    base: "ggml-base.dll" => {
        ggml_backend_dev_description(Ptr) -> Str;
    }
    ggml: "ggml.dll" => {
        ggml_backend_register(Ptr);
        ggml_backend_dev_by_type(i32) -> Ptr;
    }
    llama: "llama.dll" => {
        llama_backend_init();
        llama_log_set(Log,Ptr);
        llama_model_default_params() -> ModelParams;
        llama_model_load_from_file(Str,ModelParams) -> Ptr;
        llama_model_free(Ptr);
        llama_model_get_vocab(Ptr) -> Ptr;
        llama_context_default_params() -> ContextParams;
        llama_init_from_model(Ptr,ContextParams) -> Ptr;
        llama_free(Ptr);
        llama_get_memory(Ptr) -> Ptr;
        llama_memory_clear(Ptr,bool);
        llama_memory_seq_rm(Ptr,i32,i32,i32) -> bool;
        llama_vocab_is_eog(Ptr,i32) -> bool;
        llama_tokenize(Ptr,Str,i32,*mut i32,i32,bool,bool) -> i32;
        llama_token_to_piece(Ptr,i32,*mut c_char,i32,i32,bool) -> i32;
        llama_sampler_init_greedy() -> Ptr;
        llama_sampler_free(Ptr);
        llama_sampler_sample(Ptr,Ptr,i32) -> i32;
        llama_batch_ext_init(Ptr) -> Ptr;
        llama_batch_ext_free(Ptr);
        llama_batch_ext_clear(Ptr);
        llama_batch_ext_add_token(Ptr,i32,i32) -> i32;
        llama_batch_ext_set_output_logits(Ptr,i32,bool) -> bool;
        llama_batch_ext_set_pos(Ptr,i32,*const i32) -> bool;
        llama_process(Ptr,i32,Ptr) -> i32;
    }
    mtmd: "mtmd.dll" => {
        mtmd_helper_log_set(Log,Ptr);
        mtmd_context_params_default() -> VisionParams;
        mtmd_init_from_file(Str,Ptr,VisionParams) -> Ptr;
        mtmd_free(Ptr);
        mtmd_default_marker() -> Str;
        mtmd_bitmap_init(u32,u32,*const u8) -> Ptr;
        mtmd_bitmap_free(Ptr);
        mtmd_input_chunks_init() -> Ptr;
        mtmd_input_chunks_free(Ptr);
        mtmd_tokenize(Ptr,Ptr,*const InputText,*const Ptr,usize) -> i32;
        mtmd_helper_get_n_tokens(Ptr) -> usize;
        mtmd_helper_eval_chunks(Ptr,Ptr,Ptr,i32,i32,i32,bool,*mut i32) -> i32;
    }
}

fn load(file: &Path) -> Result<Library> {
    use libloading::os::windows::{
        LOAD_LIBRARY_SEARCH_DLL_LOAD_DIR, LOAD_LIBRARY_SEARCH_SYSTEM32, Library as WinLibrary,
    };
    // SAFETY: only the absolute paths to verified DLLs are passed here. Search
    // for dependencies beside that DLL and in System32, never the working dir.
    let dll = unsafe {
        WinLibrary::load_with_flags(
            file,
            LOAD_LIBRARY_SEARCH_DLL_LOAD_DIR | LOAD_LIBRARY_SEARCH_SYSTEM32,
        )
    }
    .with_context(|| {
        message!(
            "{} 로드 실패 · Visual C++ 2015–2022 x64 런타임을 확인하세요",
            "Failed to load {} · Check the x64 Visual C++ runtime",
            file.display()
        )
    })?;
    Ok(dll.into())
}

pub fn c_path(file: &Path) -> Result<std::ffi::CString> {
    Ok(std::ffi::CString::new(file.to_str().context(tr(
        "모델 경로가 UTF-8이 아닙니다",
        "The model path is not valid UTF-8",
    ))?)?)
}

unsafe extern "C" fn silent(_: i32, _: Str, _: Ptr) {}

impl Api {
    pub fn global(dir: &Path) -> Result<&'static Api> {
        static RUNTIME: OnceLock<Api> = OnceLock::new();
        static INIT: std::sync::Mutex<()> = std::sync::Mutex::new(());
        let _guard = INIT
            .lock()
            .map_err(|_| anyhow::anyhow!("Runtime initialization failed"))?;
        if let Some(api) = RUNTIME.get() {
            return Ok(api);
        }
        let api = Self::open(dir)?;
        Ok(RUNTIME.get_or_init(|| api))
    }

    fn register(&self, path: &Path) -> Result<Library> {
        // b13171's ggml_backend_load constructs an ANSI std::filesystem::path.
        // Load by UTF-16 with the same restricted DLL search used for the core,
        // then register the backend from the same hash-pinned distribution.
        let dll = load(path)?;
        // SAFETY: both entry points are the b13171 backend ABI. The caller
        // keeps the module alive as long as ggml's process-wide registry.
        unsafe {
            if let Ok(score) = dll.get::<unsafe extern "C" fn() -> i32>(b"ggml_backend_score\0") {
                ensure!(score() > 0, "Unsupported CPU backend");
            }
            let entry = dll.get::<unsafe extern "C" fn() -> Ptr>(b"ggml_backend_init\0")?;
            let reg = entry();
            ensure!(!reg.is_null(), "Backend initialization failed");
            (self.ggml_backend_register)(reg);
        }
        Ok(dll)
    }

    fn init_cpu(&mut self, dir: &Path) -> Result<()> {
        let cpu = if is_x86_feature_detected!("avx2")
            && is_x86_feature_detected!("f16c")
            && is_x86_feature_detected!("fma")
            && is_x86_feature_detected!("bmi2")
        {
            "ggml-cpu-haswell.dll"
        } else if is_x86_feature_detected!("sse4.2") {
            "ggml-cpu-sse42.dll"
        } else {
            "ggml-cpu-x64.dll"
        };
        // SAFETY: callbacks and loaded modules all have process lifetime.
        unsafe {
            if std::env::var_os("OCR_RS_TRACE").is_none() {
                (self.llama_log_set)(silent, ptr::null_mut());
                (self.mtmd_helper_log_set)(silent, ptr::null_mut());
            }
            let backend = self
                .register(&dir.join(cpu))
                .or_else(|_| self.register(&dir.join("ggml-cpu-x64.dll")))
                .context(tr(
                    "CPU 백엔드를 로드할 수 없습니다",
                    "Cannot load the CPU backend",
                ))?;
            self._libraries.push(backend);
            (self.llama_backend_init)();
        }
        Ok(())
    }

    pub fn gpu(&self, dir: &Path) -> Result<Ptr> {
        self.gpu_loaded
            .get_or_init(|| {
                self.register(&dir.join("ggml-vulkan.dll"))
                    .map_err(|e| format!("{e:#}"))
            })
            .as_ref()
            .map_err(|e| anyhow::anyhow!("{e}"))?;
        // SAFETY: The initialized GPU library stays in the global OnceLock.
        unsafe {
            for kind in [1, 2] {
                let device = (self.ggml_backend_dev_by_type)(kind);
                if !device.is_null() {
                    return Ok(device);
                }
            }
        }
        anyhow::bail!(tr(
            "사용 가능한 Vulkan GPU가 없습니다",
            "No Vulkan GPU available"
        ))
    }
}
