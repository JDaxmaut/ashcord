//! CrabCord mic noise suppression: RNNoise (via the pure-Rust `nnnoiseless` port)
//! compiled to wasm32-unknown-unknown. Exposes a tiny C ABI consumed by an
//! AudioWorklet. Samples cross the boundary normalized to [-1, 1]; RNNoise itself
//! expects i16-range samples ([-32768, 32767]), so we scale in and out here.
//!
//! Single instance is fine: one microphone per client.

use std::cell::UnsafeCell;

use nnnoiseless::DenoiseState;

pub const FRAME_SIZE: usize = DenoiseState::FRAME_SIZE; // 480 = 10 ms at 48 kHz

struct Globals {
    state: UnsafeCell<Option<Box<DenoiseState<'static>>>>,
    input: UnsafeCell<[f32; FRAME_SIZE]>,
    output: UnsafeCell<[f32; FRAME_SIZE]>,
    first: UnsafeCell<bool>,
}

// WASM is single-threaded; the worklet is the only caller.
unsafe impl Sync for Globals {}

static G: Globals = Globals {
    state: UnsafeCell::new(None),
    input: UnsafeCell::new([0.0; FRAME_SIZE]),
    output: UnsafeCell::new([0.0; FRAME_SIZE]),
    first: UnsafeCell::new(true),
};

/// Create the denoiser state. Call once before `denoise_run`.
#[no_mangle]
pub extern "C" fn denoise_init() {
    unsafe {
        *G.state.get() = Some(DenoiseState::new());
        *G.first.get() = true;
    }
}

/// Pointer to the FRAME_SIZE-sample input buffer (write normalized f32 here).
#[no_mangle]
pub extern "C" fn denoise_input_ptr() -> *mut f32 {
    G.input.get() as *mut f32
}

/// Pointer to the FRAME_SIZE-sample output buffer (read normalized f32 here).
#[no_mangle]
pub extern "C" fn denoise_output_ptr() -> *const f32 {
    G.output.get() as *const f32
}

/// Process one FRAME_SIZE-sample frame. Returns the voice-activity probability [0,1].
/// The very first output frame is zeroed (RNNoise fade-in artifact).
#[no_mangle]
pub extern "C" fn denoise_run() -> f32 {
    unsafe {
        let state = match (*G.state.get()).as_mut() {
            Some(s) => s,
            None => return 0.0,
        };
        let input = &*G.input.get();
        let output = &mut *G.output.get();

        // Scale normalized [-1,1] -> i16 range expected by RNNoise.
        let mut scaled = [0.0f32; FRAME_SIZE];
        for i in 0..FRAME_SIZE {
            scaled[i] = input[i] * 32767.0;
        }
        let mut out_scaled = [0.0f32; FRAME_SIZE];
        let prob = state.process_frame(&mut out_scaled, &scaled);

        let first = *G.first.get();
        *G.first.get() = false;
        for i in 0..FRAME_SIZE {
            output[i] = if first {
                0.0
            } else {
                (out_scaled[i] / 32767.0).clamp(-1.0, 1.0)
            };
        }
        prob
    }
}

/// Reset the denoiser (e.g. after a long silence / device change).
#[no_mangle]
pub extern "C" fn denoise_reset() {
    unsafe {
        *G.state.get() = Some(DenoiseState::new());
        *G.first.get() = true;
    }
}
