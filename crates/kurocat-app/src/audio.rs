//! Lightweight procedural audio synthesis and playback (`rodio`, zero binary audio assets).
//!
//! Synthesizes short, cozy sine/envelope PCM waveforms in memory (`TypingTap`, `MouseClick`,
//! `PetClick`, `PetMeow`, `KnockChime`, `BubblePop`, `Purr`), strictly honoring `ProfileSettings`
//! (`soundEnabled`, `typingSoundEnabled`, `idlePurrEnabled`, `soundMuted`, `soundVolume`) and
//! degrading gracefully to a silent no-op when no ALSA/PipeWire audio output device is present.

use std::f32::consts::{PI, TAU};
use std::num::NonZero;
use std::sync::Arc;
use std::time::{Duration, Instant};

use kurocat_core::{normalize_sound_volume, ProfileSettings};
use rodio::buffer::SamplesBuffer;
use rodio::{DeviceSinkBuilder, MixerDeviceSink};

/// Standard mono PCM synthesis sample rate (44.1 kHz).
pub const AUDIO_SAMPLE_RATE: u32 = 44_100;

/// Minimum interval between consecutive `TypingTap` cues so rapid typing bursts never clip.
pub const TYPING_TAP_MIN_INTERVAL: Duration = Duration::from_millis(22);

/// Minimum interval between consecutive `Purr` cues so rapid petting clicks never stack/clip.
pub const PURR_MIN_INTERVAL: Duration = Duration::from_millis(550);

/// Procedural sound cues played by the resident daemon.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum SoundCue {
    /// Subtle soft PBT/wooden keycap tap on local typing.
    TypingTap,
    /// Subtle crisp micro-switch click on global mouse button press.
    MouseClick,
    /// Soft chirp/pop when booping nose or patting the pet.
    PetClick,
    /// Gentle melodic cat meow glide on tail tap or playful reaction.
    PetMeow,
    /// Cozy two-note ascending chime (`C5 -> G5`) on incoming Visit knock or room join.
    KnockChime,
    /// Soft bubble pop when a speech or Visit chat bubble appears.
    BubblePop,
    /// Gentle low-frequency cat purr rumble during petting or dozing (`idlePurrEnabled`).
    Purr,
}

impl SoundCue {
    pub const ALL: [Self; 7] = [
        Self::TypingTap,
        Self::MouseClick,
        Self::PetClick,
        Self::PetMeow,
        Self::KnockChime,
        Self::BubblePop,
        Self::Purr,
    ];
}

/// Audio playback preferences projected from [`ProfileSettings`].
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct AudioConfig {
    pub sound_enabled: bool,
    pub typing_sound_enabled: bool,
    pub idle_purr_enabled: bool,
    pub sound_muted: bool,
    pub sound_volume: f64,
}

impl Default for AudioConfig {
    fn default() -> Self {
        Self::from_profile(&ProfileSettings::default())
    }
}

impl AudioConfig {
    /// Extract normalized audio settings from `ProfileSettings`.
    pub fn from_profile(settings: &ProfileSettings) -> Self {
        Self {
            sound_enabled: settings.sound_enabled,
            typing_sound_enabled: settings.typing_sound_enabled,
            idle_purr_enabled: settings.idle_purr_enabled,
            sound_muted: settings.sound_muted,
            sound_volume: normalize_sound_volume(settings.sound_volume),
        }
    }

    /// Compute the effective linear gain (`0.0..=1.0`) for `cue`, or `None` if gated/muted.
    pub fn effective_volume(&self, cue: SoundCue) -> Option<f32> {
        if !self.sound_enabled || self.sound_muted {
            return None;
        }
        if matches!(cue, SoundCue::TypingTap | SoundCue::MouseClick) && !self.typing_sound_enabled {
            return None;
        }
        if cue == SoundCue::Purr && !self.idle_purr_enabled {
            return None;
        }
        let vol = normalize_sound_volume(self.sound_volume) as f32;
        if vol <= 1e-4 {
            None
        } else {
            Some(vol)
        }
    }
}

/// Smooth raised-cosine fade-in / fade-out boundary window preventing DC clicks at buffer edges.
#[inline]
fn edge_window(sample_idx: usize, total_samples: usize, fade_samples: usize) -> f32 {
    if total_samples <= 1 || fade_samples == 0 {
        return 0.0;
    }
    let fade = fade_samples.min(total_samples / 2).max(1);
    let dist_from_end = total_samples.saturating_sub(1).saturating_sub(sample_idx);
    if sample_idx == 0 || dist_from_end == 0 {
        return 0.0;
    }
    if sample_idx < fade {
        let u = (sample_idx as f32) / (fade as f32);
        0.5 * (1.0 - (PI * u).cos())
    } else if dist_from_end < fade {
        let u = (dist_from_end as f32) / (fade as f32);
        0.5 * (1.0 - (PI * u).cos())
    } else {
        1.0
    }
}

/// Pure, deterministic procedural mono PCM synthesizer (`f32` samples in `[-1.0, 1.0]`).
pub fn synthesize_cue_samples(cue: SoundCue, volume: f32, sample_rate: u32) -> Vec<f32> {
    if !volume.is_finite() || volume <= 0.0 || sample_rate == 0 {
        return Vec::new();
    }
    let vol = volume.clamp(0.0, 1.0);
    let sr = sample_rate as f32;

    let duration_secs = match cue {
        SoundCue::TypingTap => 0.034,
        SoundCue::MouseClick => 0.028,
        SoundCue::PetClick => 0.055,
        SoundCue::PetMeow => 0.190,
        SoundCue::KnockChime => 0.250,
        SoundCue::BubblePop => 0.046,
        SoundCue::Purr => 0.720,
    };

    let total_samples = ((duration_secs * sr).round() as usize).max(8);
    let fade_samples = ((0.0025 * sr).round() as usize).max(2);
    let mut out = Vec::with_capacity(total_samples);
    let mut phase_primary = 0.0_f32;
    let mut phase_secondary = 0.0_f32;

    for i in 0..total_samples {
        let t = (i as f32) / sr;
        let progress = (i as f32) / (total_samples.saturating_sub(1).max(1) as f32);
        let win = edge_window(i, total_samples, fade_samples);

        let raw = match cue {
            SoundCue::TypingTap => {
                // Soft mechanical thock: 220 -> 125 Hz body + short 840 Hz transient click
                let f_body = 220.0 - 95.0 * progress;
                phase_primary = (phase_primary + TAU * f_body / sr).rem_euclid(TAU);
                phase_secondary = (phase_secondary + TAU * 840.0 / sr).rem_euclid(TAU);
                let body_env = (-t * 105.0).exp();
                let transient_env = (-t * 420.0).exp();
                0.18 * (0.78 * phase_primary.sin() * body_env
                    + 0.22 * phase_secondary.sin() * transient_env)
            }
            SoundCue::MouseClick => {
                // Subtle micro-switch snap: 1120 -> 640 Hz crisp transient + 280 Hz soft shell resonance
                let f_snap = 1120.0 - 480.0 * progress;
                phase_primary = (phase_primary + TAU * f_snap / sr).rem_euclid(TAU);
                phase_secondary = (phase_secondary + TAU * 280.0 / sr).rem_euclid(TAU);
                let snap_env = (-t * 310.0).exp();
                let body_env = (-t * 125.0).exp();
                0.15 * (0.58 * phase_primary.sin() * snap_env
                    + 0.42 * phase_secondary.sin() * body_env)
            }
            SoundCue::PetClick => {
                // Cute rising boop chirp: 520 -> 880 Hz
                let freq = 520.0 + 360.0 * progress.sqrt();
                phase_primary = (phase_primary + TAU * freq / sr).rem_euclid(TAU);
                let env = (-t * 42.0).exp();
                0.24 * phase_primary.sin() * env
            }
            SoundCue::PetMeow => {
                // Gentle cat meow contour: 560 -> 770 Hz (peak around 35%) -> 480 Hz
                let contour = if progress < 0.35 {
                    let u = progress / 0.35;
                    560.0 + 210.0 * (u * PI * 0.5).sin()
                } else {
                    let u = (progress - 0.35) / 0.65;
                    770.0 - 290.0 * u
                };
                phase_primary = (phase_primary + TAU * contour / sr).rem_euclid(TAU);
                phase_secondary = (phase_secondary + TAU * (contour * 2.0) / sr).rem_euclid(TAU);
                let vibrato = 1.0 + 0.04 * (TAU * 6.5 * t).sin();
                let env = (PI * progress).sin().max(0.0).powf(0.75) * (-t * 3.2).exp() * vibrato;
                0.22 * (0.80 * phase_primary.sin() + 0.20 * phase_secondary.sin()) * env
            }
            SoundCue::KnockChime => {
                // Cozy two-note door bell: C5 (523.25 Hz) + G5 (783.99 Hz at +92ms)
                let note1 = (TAU * 523.25 * t).sin() * (-t * 13.0).exp();
                let note2 = if t >= 0.092 {
                    let t2 = t - 0.092;
                    let attack2 = ((t2 / 0.004).min(1.0) * PI * 0.5).sin();
                    (TAU * 783.99 * t2).sin() * (-t2 * 12.0).exp() * attack2
                } else {
                    0.0
                };
                0.25 * (0.55 * note1 + 0.65 * note2)
            }
            SoundCue::BubblePop => {
                // Crisp soft speech-bubble pop: 410 -> 710 Hz
                let freq = 410.0 + 300.0 * progress;
                phase_primary = (phase_primary + TAU * freq / sr).rem_euclid(TAU);
                let env = (-t * 50.0).exp();
                0.20 * phase_primary.sin() * env
            }
            SoundCue::Purr => {
                // Warm low-frequency cat purr: ~27 Hz laryngeal rumble + 2nd/3rd warm harmonics
                // modulated by a 25 Hz rhythmic purr flutter and soft breath swell.
                let f0 = 26.5 + 1.8 * (PI * progress).sin();
                phase_primary = (phase_primary + TAU * f0 / sr).rem_euclid(TAU);
                phase_secondary = (phase_secondary + TAU * (f0 * 2.0) / sr).rem_euclid(TAU);
                let flutter = 0.56 + 0.44 * (0.5 * (1.0 - (TAU * 25.0 * t).cos()));
                let swell = (PI * progress).sin().max(0.0).powf(0.55);
                let rumble = 0.52 * phase_primary.sin()
                    + 0.33 * phase_secondary.sin()
                    + 0.15 * (phase_primary * 3.0).sin();
                0.23 * rumble * flutter * swell
            }
        };

        out.push((raw * win * vol).clamp(-1.0, 1.0));
    }

    out
}

/// Lightweight audio playback engine backed by `rodio` (or silent headless fallback).
pub struct AudioEngine {
    config: AudioConfig,
    sink: Option<MixerDeviceSink>,
    unit_templates: [(SoundCue, Arc<[f32]>); 7],
    last_typing_tap: Option<Instant>,
    last_mouse_click: Option<Instant>,
    last_purr: Option<Instant>,
    played_count: u64,
}

impl std::fmt::Debug for AudioEngine {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("AudioEngine")
            .field("config", &self.config)
            .field("has_device", &self.sink.is_some())
            .field("played_count", &self.played_count)
            .finish()
    }
}

impl AudioEngine {
    /// Open the default OS audio sink via `rodio`, falling back silently if unavailable.
    pub fn new(config: AudioConfig) -> Self {
        let sink = match DeviceSinkBuilder::open_default_sink() {
            Ok(mut handle) => {
                handle.log_on_drop(false);
                Some(handle)
            }
            Err(err) => {
                tracing::info!("audio output unavailable ({err}); continuing silent");
                None
            }
        };
        Self::with_optional_sink(config, sink)
    }

    /// Construct a deterministic headless `AudioEngine` without opening any OS audio device.
    #[cfg(test)]
    pub fn new_headless(config: AudioConfig) -> Self {
        Self::with_optional_sink(config, None)
    }

    fn with_optional_sink(config: AudioConfig, sink: Option<MixerDeviceSink>) -> Self {
        let unit_templates = SoundCue::ALL.map(|cue| {
            (
                cue,
                Arc::from(synthesize_cue_samples(cue, 1.0, AUDIO_SAMPLE_RATE)),
            )
        });
        Self {
            config,
            sink,
            unit_templates,
            last_typing_tap: None,
            last_mouse_click: None,
            last_purr: None,
            played_count: 0,
        }
    }

    /// Update live audio configuration (`soundEnabled`, `typingSoundEnabled`, `soundMuted`, `soundVolume`).
    pub fn set_config(&mut self, config: AudioConfig) {
        self.config = config;
    }

    /// Total number of sound cues triggered (passing mute/volume/rate-limit checks).
    #[cfg(test)]
    #[inline]
    pub fn played_count(&self) -> u64 {
        self.played_count
    }

    /// Evaluate mute/volume/rate-limit gates at `now` and return scaled PCM samples if audible.
    pub fn prepare_samples(&mut self, cue: SoundCue, now: Instant) -> Option<Vec<f32>> {
        let vol = self.config.effective_volume(cue)?;

        if cue == SoundCue::TypingTap {
            if let Some(prev) = self.last_typing_tap {
                if now.saturating_duration_since(prev) < TYPING_TAP_MIN_INTERVAL {
                    return None;
                }
            }
            self.last_typing_tap = Some(now);
        } else if cue == SoundCue::MouseClick {
            if let Some(prev) = self.last_mouse_click {
                if now.saturating_duration_since(prev) < TYPING_TAP_MIN_INTERVAL {
                    return None;
                }
            }
            self.last_mouse_click = Some(now);
        } else if cue == SoundCue::Purr {
            if let Some(prev) = self.last_purr {
                if now.saturating_duration_since(prev) < PURR_MIN_INTERVAL {
                    return None;
                }
            }
            self.last_purr = Some(now);
        }

        let template = self
            .unit_templates
            .iter()
            .find_map(|(k, buf)| (*k == cue).then_some(buf))?;

        let scaled: Vec<f32> = template
            .iter()
            .map(|&s| (s * vol).clamp(-1.0, 1.0))
            .collect();
        self.played_count = self.played_count.saturating_add(1);
        Some(scaled)
    }

    /// Synthesize/scale and mix `cue` onto the default audio output device (no-op if gated or headless).
    pub fn play(&mut self, cue: SoundCue) {
        let Some(samples) = self.prepare_samples(cue, Instant::now()) else {
            return;
        };
        let Some(sink) = &self.sink else {
            return;
        };
        let channels = NonZero::new(1).expect("1 channel is non-zero");
        let rate = NonZero::new(AUDIO_SAMPLE_RATE).expect("44100 Hz is non-zero");
        sink.mixer()
            .add(SamplesBuffer::new(channels, rate, samples));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn procedural_cues_synthesize_bounded_cleanly_windowed_waveforms() {
        for cue in SoundCue::ALL {
            let full = synthesize_cue_samples(cue, 1.0, AUDIO_SAMPLE_RATE);
            assert!(
                full.len() > 1000,
                "expected substantial PCM buffer for {cue:?}, got {}",
                full.len()
            );
            // Zero boundary pop at exact endpoints
            assert_eq!(full.first().copied(), Some(0.0));
            assert_eq!(full.last().copied(), Some(0.0));

            let mut peak_full = 0.0_f32;
            for &s in &full {
                assert!(s.is_finite(), "non-finite sample in {cue:?}");
                assert!(
                    (-1.0..=1.0).contains(&s),
                    "out-of-range sample {s} in {cue:?}"
                );
                peak_full = peak_full.max(s.abs());
            }
            assert!(
                peak_full > 0.05 && peak_full <= 1.0,
                "unexpected peak amplitude {peak_full} for {cue:?}"
            );

            // Half volume scales peak amplitude proportionally
            let half = synthesize_cue_samples(cue, 0.5, AUDIO_SAMPLE_RATE);
            let peak_half = half.iter().fold(0.0_f32, |acc, s| acc.max(s.abs()));
            assert!(
                (peak_half - peak_full * 0.5).abs() < 1e-4,
                "expected linear volume scaling for {cue:?}: half={peak_half}, full={peak_full}"
            );
        }

        // Zero or invalid volume/sample_rate produces empty buffer safely
        assert!(synthesize_cue_samples(SoundCue::PetClick, 0.0, AUDIO_SAMPLE_RATE).is_empty());
        assert!(synthesize_cue_samples(SoundCue::PetClick, f32::NAN, AUDIO_SAMPLE_RATE).is_empty());
        assert!(synthesize_cue_samples(SoundCue::PetClick, 1.0, 0).is_empty());
    }

    #[test]
    fn audio_engine_honors_mute_typing_toggle_volume_and_rate_limit() {
        let base_cfg = AudioConfig {
            sound_enabled: true,
            typing_sound_enabled: false,
            idle_purr_enabled: false,
            sound_muted: false,
            sound_volume: 0.8,
        };
        let mut engine = AudioEngine::new_headless(base_cfg);
        let t0 = Instant::now();

        // Typing sound disabled by default -> TypingTap suppressed, PetClick plays
        assert!(engine.prepare_samples(SoundCue::TypingTap, t0).is_none());
        assert!(engine.prepare_samples(SoundCue::PetClick, t0).is_some());
        assert_eq!(engine.played_count(), 1);

        // Enable typing sound -> TypingTap plays, immediate second tap within 22ms is rate-limited
        engine.set_config(AudioConfig {
            typing_sound_enabled: true,
            ..base_cfg
        });
        assert!(engine.prepare_samples(SoundCue::TypingTap, t0).is_some());
        assert!(engine
            .prepare_samples(SoundCue::TypingTap, t0 + Duration::from_millis(8))
            .is_none());
        assert!(engine
            .prepare_samples(SoundCue::TypingTap, t0 + Duration::from_millis(30))
            .is_some());
        assert_eq!(engine.played_count(), 3);

        // Global mute suppresses all cues
        engine.set_config(AudioConfig {
            typing_sound_enabled: true,
            sound_muted: true,
            ..base_cfg
        });
        for cue in SoundCue::ALL {
            assert!(engine
                .prepare_samples(cue, t0 + Duration::from_secs(1))
                .is_none());
        }

        // Master sound_enabled = false or sound_volume = 0.0 suppresses all cues
        engine.set_config(AudioConfig {
            sound_enabled: false,
            typing_sound_enabled: true,
            ..base_cfg
        });
        assert!(engine
            .prepare_samples(SoundCue::KnockChime, t0 + Duration::from_secs(2))
            .is_none());

        engine.set_config(AudioConfig {
            sound_enabled: true,
            typing_sound_enabled: true,
            sound_volume: 0.0,
            ..base_cfg
        });
        assert!(engine
            .prepare_samples(SoundCue::PetMeow, t0 + Duration::from_secs(3))
            .is_none());
        assert_eq!(engine.played_count(), 3);
    }

    #[test]
    fn mouse_click_cue_honors_typing_sound_sound_enabled_and_mute_gates() {
        let mut cfg = AudioConfig {
            sound_enabled: true,
            typing_sound_enabled: false,
            idle_purr_enabled: false,
            sound_muted: false,
            sound_volume: 0.75,
        };
        let mut engine = AudioEngine::new_headless(cfg);
        let t0 = Instant::now();

        // Suppressed when typing_sound_enabled == false
        assert!(engine.prepare_samples(SoundCue::MouseClick, t0).is_none());

        // Audible when typing_sound_enabled && sound_enabled && !sound_muted
        cfg.typing_sound_enabled = true;
        engine.set_config(cfg);
        assert!(engine.prepare_samples(SoundCue::MouseClick, t0).is_some());
        // Rate-limited within 22ms burst
        assert!(engine
            .prepare_samples(SoundCue::MouseClick, t0 + Duration::from_millis(5))
            .is_none());

        // Suppressed when muted or master sound disabled
        cfg.sound_muted = true;
        engine.set_config(cfg);
        assert!(engine
            .prepare_samples(SoundCue::MouseClick, t0 + Duration::from_secs(1))
            .is_none());

        cfg.sound_muted = false;
        cfg.sound_enabled = false;
        engine.set_config(cfg);
        assert!(engine
            .prepare_samples(SoundCue::MouseClick, t0 + Duration::from_secs(2))
            .is_none());
    }

    #[test]
    fn procedural_purr_is_gentle_low_frequency_and_gated_by_idle_purr_enabled() {
        let purr = synthesize_cue_samples(SoundCue::Purr, 1.0, AUDIO_SAMPLE_RATE);
        assert!(
            purr.len() >= 26_000,
            "expected cozy ~0.65s+ purr waveform, got {} samples",
            purr.len()
        );
        assert_eq!(purr.first().copied(), Some(0.0));
        assert_eq!(purr.last().copied(), Some(0.0));

        // Estimate fundamental/dominant frequency via zero crossings (< 180 Hz low-frequency rumble)
        let mut zero_crossings = 0_usize;
        for pair in purr.windows(2) {
            if (pair[0] >= 0.0 && pair[1] < 0.0) || (pair[0] < 0.0 && pair[1] >= 0.0) {
                zero_crossings += 1;
            }
        }
        let duration_secs = purr.len() as f32 / AUDIO_SAMPLE_RATE as f32;
        let est_hz = (zero_crossings as f32 * 0.5) / duration_secs;
        assert!(
            (20.0..180.0).contains(&est_hz),
            "expected low-frequency purr rumble (20..180 Hz), got {est_hz:.1} Hz"
        );

        let peak = purr.iter().fold(0.0_f32, |acc, &s| acc.max(s.abs()));
        assert!(
            (0.08..=0.40).contains(&peak),
            "expected gentle purr amplitude in 0.08..=0.40, got {peak}"
        );

        // Default idle_purr_enabled = false -> SoundCue::Purr suppressed even when sound is enabled
        let t0 = Instant::now();
        let mut engine = AudioEngine::new_headless(AudioConfig::default());
        assert!(!AudioConfig::default().idle_purr_enabled);
        assert!(engine.prepare_samples(SoundCue::Purr, t0).is_none());

        // Enabling idle_purr_enabled allows Purr, rate-limited by PURR_MIN_INTERVAL
        engine.set_config(AudioConfig {
            sound_enabled: true,
            typing_sound_enabled: false,
            idle_purr_enabled: true,
            sound_muted: false,
            sound_volume: 0.75,
        });
        assert!(engine.prepare_samples(SoundCue::Purr, t0).is_some());
        assert!(engine
            .prepare_samples(SoundCue::Purr, t0 + Duration::from_millis(120))
            .is_none());
        assert!(engine
            .prepare_samples(
                SoundCue::Purr,
                t0 + PURR_MIN_INTERVAL + Duration::from_millis(20)
            )
            .is_some());
        assert_eq!(engine.played_count(), 2);

        // Muting or disabling master sound suppresses Purr immediately
        engine.set_config(AudioConfig {
            sound_enabled: true,
            typing_sound_enabled: false,
            idle_purr_enabled: true,
            sound_muted: true,
            sound_volume: 0.75,
        });
        assert!(engine
            .prepare_samples(SoundCue::Purr, t0 + Duration::from_secs(3))
            .is_none());
    }
}
