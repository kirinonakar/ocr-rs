use super::{
    Device, Mode,
    ffi::{Api, InputText, Ptr, c_path},
};
use crate::locale::tr;
use crate::message;
use crate::{
    Assets, Control,
    assets::{MODEL, PROJECTOR},
};
use anyhow::{Context, Result, ensure};
use image::RgbImage;
use std::{
    ffi::{CStr, CString},
    ptr,
};

const CTX: u32 = 8192;
const BATCH: u32 = 512;

struct Handle(Ptr, unsafe extern "C" fn(Ptr));

impl Handle {
    fn new(raw: Ptr, free: unsafe extern "C" fn(Ptr), what: &str) -> Result<Self> {
        ensure!(
            !raw.is_null(),
            message!(
                "llama.cpp 초기화 실패 · {what}",
                "llama.cpp initialization failed · {what}"
            )
        );
        Ok(Self(raw, free))
    }
}

impl Drop for Handle {
    fn drop(&mut self) {
        // SAFETY: each successful initialization creates exactly one owner,
        // paired with its corresponding destructor in the process-lifetime API.
        unsafe { (self.1)(self.0) }
    }
}

/// Owns one decoder with its matching vision projector. Fields are ordered
/// so that the two consumers are dropped before the shared language model.
pub struct Recognizer {
    api: &'static Api,
    vision: Handle,
    ctx: Handle,
    model: Handle,
    pub backend: String,
}

pub struct Generation {
    pub text: String,
    pub warning: Option<String>,
}

impl Recognizer {
    pub fn new(assets: &Assets, device: Device, spotting: bool, control: &Control) -> Result<Self> {
        assets.verify(control)?;
        let api = Api::global(&assets.runtime())?;
        if device != Device::Cpu {
            let result = api
                .gpu(&assets.runtime())
                .and_then(|gpu| Self::open(api, assets, gpu, spotting, control));
            match result {
                Ok(engine) => return Ok(engine),
                Err(e) if device == Device::Auto => {
                    control.status(message!("{e} · CPU 사용", "{e} · Switching to CPU"))
                }
                Err(e) => return Err(e),
            }
        }
        Self::open(api, assets, ptr::null_mut(), spotting, control)
    }

    fn open(
        api: &'static Api,
        assets: &Assets,
        gpu: Ptr,
        spotting: bool,
        control: &Control,
    ) -> Result<Self> {
        control.check()?;
        let on_gpu = !gpu.is_null();
        let model_path = c_path(&assets.root.join(MODEL))?;
        let projector = c_path(&assets.root.join(PROJECTOR))?;
        let threads = std::thread::available_parallelism()
            .map_or(4, |n| n.get().div_ceil(2).clamp(1, 10)) as i32;
        // SAFETY: a verified, version-locked DLL provides the default params.
        // The path strings and null-terminated device list live through loading.
        // The ctx and projector borrow the model for their entire lifetime.
        unsafe {
            let backend = if on_gpu {
                let desc = (api.ggml_backend_dev_description)(gpu);
                ensure!(
                    !desc.is_null(),
                    tr("GPU 정보 오류", "Invalid GPU information")
                );
                format!("Vulkan · {}", CStr::from_ptr(desc).to_string_lossy())
            } else {
                format!("CPU · {threads} threads")
            };
            control.status(message!(
                "PaddleOCR-VL 1.8 로드 중 · {backend}",
                "Loading PaddleOCR-VL 1.8 · {backend}"
            ));
            let mut mp = (api.llama_model_default_params)();
            let mut devices = [gpu, ptr::null_mut()];
            mp.devices = devices.as_mut_ptr();
            mp.split_mode = 0;
            mp.n_gpu_layers = if on_gpu { 99 } else { 0 };
            let model = Handle::new(
                (api.llama_model_load_from_file)(model_path.as_ptr(), mp),
                api.llama_model_free,
                "PaddleOCR-VL 1.8",
            )?;
            control.check()?;
            let mut cp = (api.llama_context_default_params)();
            cp.n_ctx = CTX;
            cp.n_batch = BATCH;
            cp.n_ubatch = BATCH;
            cp.n_threads = threads;
            cp.n_threads_batch = threads;
            cp.offload_kqv = on_gpu;
            cp.op_offload = on_gpu;
            let ctx = Handle::new(
                (api.llama_init_from_model)(model.0, cp),
                api.llama_free,
                "decoder",
            )?;
            let mut vp = (api.mtmd_context_params_default)();
            vp.use_gpu = on_gpu;
            vp.device = gpu;
            vp.print_timings = false;
            vp.warmup = false;
            vp.n_threads = threads;
            if spotting {
                vp.image_max_tokens = 2048;
            }
            let vision = Handle::new(
                (api.mtmd_init_from_file)(projector.as_ptr(), model.0, vp),
                api.mtmd_free,
                "vision projector",
            )?;
            Ok(Self {
                api,
                vision,
                ctx,
                model,
                backend,
            })
        }
    }

    pub fn generate(
        &mut self,
        rgb: &RgbImage,
        mode: Mode,
        max_tokens: usize,
        control: &Control,
    ) -> Result<Generation> {
        control.check()?;
        let (width, height) = rgb.dimensions();
        ensure!(
            width > 0 && height > 0 && u64::from(width) * u64::from(height) <= 100_000_000,
            tr("잘못된 영역 크기", "Invalid image dimensions")
        );
        let api = self.api;
        let ctx = self.ctx.0;
        // SAFETY: inference is exclusive (&mut self). RgbImage supplies packed
        // RGB8, text and image storage outlive mtmd_tokenize and evaluation.
        // Only the last, valid logit is sampled. All returned lengths and
        // pointers are checked before dereferencing or slicing.
        unsafe {
            let memory = (api.llama_get_memory)(ctx);
            let vocab = (api.llama_model_get_vocab)(self.model.0);
            ensure!(
                !memory.is_null() && !vocab.is_null(),
                tr("잘못된 모델 상태", "Invalid model state")
            );
            (api.llama_memory_clear)(memory, true);
            let bitmap = Handle::new(
                (api.mtmd_bitmap_init)(width, height, rgb.as_ptr()),
                api.mtmd_bitmap_free,
                "bitmap",
            )?;
            let chunks = Handle::new(
                (api.mtmd_input_chunks_init)(),
                api.mtmd_input_chunks_free,
                "chunks",
            )?;
            let marker = CStr::from_ptr((api.mtmd_default_marker)()).to_str()?;
            // mtmd inserts IMAGE_START and IMAGE_END around the visual tokens.
            let prompt = CString::new(format!(
                "<|begin_of_sentence|>User: {marker}{}\nAssistant:\n",
                mode.prompt()
            ))?;
            let text = InputText {
                text: prompt.as_ptr(),
                text_len: prompt.as_bytes().len(),
                add_special: false,
                parse_special: true,
            };
            let code = (api.mtmd_tokenize)(self.vision.0, chunks.0, &text, &bitmap.0, 1);
            ensure!(
                code == 0,
                message!(
                    "이미지 토큰화 실패 ({code})",
                    "Image tokenization failed ({code})"
                )
            );
            let used = (api.mtmd_helper_get_n_tokens)(chunks.0);
            ensure!(
                used > 0 && used < CTX as usize,
                message!(
                    "입력 토큰이 너무 많습니다 ({used})",
                    "Too many input tokens ({used})"
                )
            );
            let mut pos = 0;
            let code = (api.mtmd_helper_eval_chunks)(
                self.vision.0,
                ctx,
                chunks.0,
                0,
                0,
                BATCH as i32,
                true,
                &mut pos,
            );
            ensure!(
                code == 0,
                message!(
                    "이미지 인코딩 실패 ({code})",
                    "Image encoding failed ({code})"
                )
            );
            let sampler = Handle::new(
                (api.llama_sampler_init_greedy)(),
                api.llama_sampler_free,
                "sampler",
            )?;
            let batch = Handle::new(
                (api.llama_batch_ext_init)(ctx),
                api.llama_batch_ext_free,
                "batch",
            )?;
            let mut output = Vec::<u8>::new();
            let mut ids = Vec::new();
            let mut piece = vec![0u8; 512];
            let mut warning = Some(
                tr(
                    "출력 토큰 한도에 도달했습니다",
                    "Output token limit reached",
                )
                .to_owned(),
            );
            for _ in 0..max_tokens.min(CTX as usize - used) {
                control.check()?;
                let id = (api.llama_sampler_sample)(sampler.0, ctx, -1);
                ensure!(id >= 0, tr("토큰 생성 실패", "Token generation failed"));
                if (api.llama_vocab_is_eog)(vocab, id) {
                    warning = None;
                    break;
                }
                ids.push(id);
                if stuck(&ids) {
                    warning = Some(
                        tr(
                            "동일한 내용이 반복되어 인식을 중단했습니다",
                            "Repetition detected. Recognition stopped for this region.",
                        )
                        .to_owned(),
                    );
                    break;
                }
                let mut n = (api.llama_token_to_piece)(
                    vocab,
                    id,
                    piece.as_mut_ptr().cast(),
                    piece.len() as i32,
                    0,
                    true,
                );
                if n < 0 {
                    ensure!(
                        n >= -1024 * 1024,
                        tr("비정상 토큰 길이", "Invalid token length")
                    );
                    piece.resize((-n) as usize, 0);
                    n = (api.llama_token_to_piece)(
                        vocab,
                        id,
                        piece.as_mut_ptr().cast(),
                        piece.len() as i32,
                        0,
                        true,
                    );
                }
                output.extend_from_slice(
                    piece
                        .get(..n as usize)
                        .context(tr("토큰 변환 실패", "Token conversion failed"))?,
                );
                (api.llama_batch_ext_clear)(batch.0);
                let index = (api.llama_batch_ext_add_token)(batch.0, 0, id);
                ensure!(
                    index == 0
                        && (api.llama_batch_ext_set_pos)(batch.0, index, &pos)
                        && (api.llama_batch_ext_set_output_logits)(batch.0, index, true),
                    tr("토큰 배치 오류", "Invalid token batch")
                );
                let code = (api.llama_process)(ctx, 1, batch.0);
                ensure!(
                    code == 0,
                    message!(
                        "토큰 디코딩 실패 ({code})",
                        "Token decoding failed ({code})"
                    )
                );
                pos += 1;
            }
            Ok(Generation {
                text: String::from_utf8_lossy(&output).trim().to_owned(),
                warning,
            })
        }
    }
}

fn stuck(tokens: &[i32]) -> bool {
    if tokens.len() < 96 || !tokens.len().is_multiple_of(8) {
        return false;
    }
    (1..=64.min(tokens.len() / 5)).any(|period| {
        let len = 96.max(period * 5);
        let tail = &tokens[tokens.len() - len..];
        tail[period..] == tail[..len - period]
    })
}
