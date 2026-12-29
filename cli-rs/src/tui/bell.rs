//! Pure-Rust terminal bell / notification cue synthesis and playback.
//!
//! Zero external crate dependencies: synthesizes the selected WAV cue directly
//! in memory and plays it asynchronously via the platform audio player
//! (`pw-play`/`paplay`/`aplay` on Linux, `afplay` on macOS), falling back to
//! ASCII BEL (`\x07`) if unavailable.
//!
//! Set `CHAMP_BELL=0` (or `false`/`off`) to mute audio cues.

use std::io::Write;
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};

static BELL_SEQ: AtomicU64 = AtomicU64::new(0);

const SAMPLE_RATE: u32 = 44_100;
const MASTER_GAIN: f32 = 0.42;
const WARMTH_CUTOFF_HZ: f32 = 3_600.0;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BellCue {
    /// Selected muted low wood knock for error alerts
    /// (`pitch=100%`, `decay=100%`, `warmth=3600Hz`).
    MutedWoodError,
}

/// Returns true unless the user explicitly muted bell cues via `CHAMP_BELL`.
pub fn bell_enabled() -> bool {
    match std::env::var("CHAMP_BELL") {
        Ok(val) => {
            let lower = val.trim().to_ascii_lowercase();
            !matches!(lower.as_str(), "0" | "false" | "off" | "no" | "mute")
        }
        Err(_) => true,
    }
}

/// Renders the requested cue into a 16-bit mono PCM WAV byte buffer.
pub fn render_cue_wav(cue: BellCue) -> Vec<u8> {
    match cue {
        BellCue::MutedWoodError => render_muted_wood_error_wav(),
    }
}

/// Fires the cue on a detached background thread so the TUI render loop never blocks.
pub fn play_async(cue: BellCue) {
    if !bell_enabled() {
        return;
    }
    std::thread::spawn(move || {
        if !try_play_wav_bytes(&render_cue_wav(cue)) {
            let mut out = std::io::stdout();
            let _ = out.write_all(b"\x07");
            let _ = out.flush();
        }
    });
}

fn try_play_wav_bytes(wav: &[u8]) -> bool {
    let seq = BELL_SEQ.fetch_add(1, Ordering::Relaxed);
    let path = std::env::temp_dir().join(format!("champ-bell-{}-{seq}.wav", std::process::id()));
    if std::fs::write(&path, wav).is_err() {
        return false;
    }
    let played = run_platform_player(&path);
    let _ = std::fs::remove_file(&path);
    played
}

#[cfg(target_os = "macos")]
fn run_platform_player(path: &std::path::Path) -> bool {
    Command::new("afplay")
        .arg(path)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .is_ok_and(|s| s.success())
}

#[cfg(target_os = "linux")]
fn run_platform_player(path: &std::path::Path) -> bool {
    for bin in ["pw-play", "paplay", "aplay"] {
        let mut cmd = Command::new(bin);
        if bin == "aplay" {
            cmd.arg("-q");
        }
        let ok = cmd
            .arg(path)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
            .is_ok_and(|s| s.success());
        if ok {
            return true;
        }
    }
    false
}

#[cfg(not(any(target_os = "linux", target_os = "macos")))]
fn run_platform_player(_path: &std::path::Path) -> bool {
    false
}

fn render_muted_wood_error_wav() -> Vec<u8> {
    // Matches the auditioned `muted_wood_err` recipe:
    //   strike(600 Hz, level=0.18)
    //   bell(261.63 Hz, dur=0.32, partials=[(1,0.65,1),(1.5,0.25,0.5)], filterMult=0.45)
    //   bell(220.00 Hz, delay=0.11, dur=0.38, partials=[(1,0.65,1),(1.5,0.22,0.5)], filterMult=0.40)
    let total_secs = 0.54f32;
    let num_samples = (SAMPLE_RATE as f32 * total_secs) as usize;
    let mut buf = vec![0.0f32; num_samples];

    mix_strike(&mut buf, 600.0, 0.0, 0.18);
    mix_filtered_bell(
        &mut buf,
        261.63,
        0.0,
        0.32,
        &[(1.0, 0.65, 1.0), (1.5, 0.25, 0.5)],
        0.45,
    );
    mix_filtered_bell(
        &mut buf,
        220.0,
        0.11,
        0.38,
        &[(1.0, 0.65, 1.0), (1.5, 0.22, 0.5)],
        0.40,
    );

    encode_pcm16_wav(&buf, SAMPLE_RATE)
}

fn mix_filtered_bell(
    out: &mut [f32],
    base_freq: f32,
    delay_secs: f32,
    duration_secs: f32,
    partials: &[(f32, f32, f32)],
    filter_mult: f32,
) {
    let start_idx = (delay_secs * SAMPLE_RATE as f32) as usize;
    let max_idx = out
        .len()
        .min(start_idx + (duration_secs * SAMPLE_RATE as f32) as usize + 1);
    let cutoff = (WARMTH_CUTOFF_HZ * filter_mult).min(12_000.0);
    let dt = 1.0 / SAMPLE_RATE as f32;
    let rc = 1.0 / (2.0 * std::f32::consts::PI * cutoff);
    let alpha = dt / (rc + dt);
    let attack_secs = 0.004f32;
    let mut lp_state = 0.0f32;

    for (i, sample_out) in out[start_idx..max_idx].iter_mut().enumerate() {
        let t = i as f32 * dt;
        let mut raw = 0.0f32;
        for &(ratio, amp, decay_mult) in partials {
            let d = (duration_secs * decay_mult).max(0.001);
            let env = if t < attack_secs {
                t / attack_secs
            } else {
                // Smooth exponential decay down to -80 dB at t = d.
                let norm = ((t - attack_secs) / d).clamp(0.0, 1.0);
                (-9.21034 * norm).exp()
            };
            raw += amp * env * (2.0 * std::f32::consts::PI * base_freq * ratio * t).sin();
        }
        lp_state += alpha * (raw - lp_state);
        *sample_out += MASTER_GAIN * lp_state;
    }
}

fn mix_strike(out: &mut [f32], freq_hz: f32, delay_secs: f32, level: f32) {
    // Deterministic PRNG for the brief 18ms wood knock transient (no rand crate needed).
    let start_idx = (delay_secs * SAMPLE_RATE as f32) as usize;
    let len = (SAMPLE_RATE as f32 * 0.018) as usize;
    let max_idx = out.len().min(start_idx + len);
    let dt = 1.0 / SAMPLE_RATE as f32;
    let rc = 1.0 / (2.0 * std::f32::consts::PI * freq_hz);
    let alpha = dt / (rc + dt);
    let mut seed: u32 = 0x5EED_CAFE;
    let mut lp = 0.0f32;

    for (i, sample_out) in out[start_idx..max_idx].iter_mut().enumerate() {
        seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
        let white = ((seed >> 8) as f32 / (1u32 << 23) as f32) - 1.0;
        let env = (-(i as f32) / (len as f32 * 0.28)).exp();
        lp += alpha * (white * env - lp);
        *sample_out += MASTER_GAIN * level * lp;
    }
}

fn encode_pcm16_wav(samples: &[f32], sample_rate: u32) -> Vec<u8> {
    let data_bytes = (samples.len() * 2) as u32;
    let mut wav = Vec::with_capacity(44 + data_bytes as usize);
    wav.extend_from_slice(b"RIFF");
    wav.extend_from_slice(&(36 + data_bytes).to_le_bytes());
    wav.extend_from_slice(b"WAVE");
    wav.extend_from_slice(b"fmt ");
    wav.extend_from_slice(&16u32.to_le_bytes()); // PCM chunk size
    wav.extend_from_slice(&1u16.to_le_bytes()); // PCM format
    wav.extend_from_slice(&1u16.to_le_bytes()); // mono
    wav.extend_from_slice(&sample_rate.to_le_bytes());
    wav.extend_from_slice(&(sample_rate * 2).to_le_bytes()); // byte rate
    wav.extend_from_slice(&2u16.to_le_bytes()); // block align
    wav.extend_from_slice(&16u16.to_le_bytes()); // bits per sample
    wav.extend_from_slice(b"data");
    wav.extend_from_slice(&data_bytes.to_le_bytes());
    for &s in samples {
        let clamped = s.clamp(-1.0, 1.0);
        let pcm = (clamped * i16::MAX as f32) as i16;
        wav.extend_from_slice(&pcm.to_le_bytes());
    }
    wav
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn muted_wood_error_wav_has_valid_header_and_nonzero_energy() {
        let wav = render_cue_wav(BellCue::MutedWoodError);
        assert!(wav.len() > 44);
        assert_eq!(&wav[0..4], b"RIFF");
        assert_eq!(&wav[8..12], b"WAVE");
        assert_eq!(&wav[12..16], b"fmt ");
        assert_eq!(&wav[36..40], b"data");

        let peak = wav[44..]
            .chunks_exact(2)
            .map(|c| i16::from_le_bytes([c[0], c[1]]).unsigned_abs())
            .max()
            .unwrap_or(0);
        assert!(peak > 500, "expected audible PCM amplitude, got {peak}");
    }
}
