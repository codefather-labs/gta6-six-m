use sixm_protocol::{Vec3, VoiceMode, MAX_VOICE_FRAME_BYTES};
use std::collections::HashMap;
use std::sync::Mutex;
use std::time::{Duration, Instant};
use uuid::Uuid;

/// Maximum accepted VoIP frames per second per speaker session (P1.6 DoS guard).
pub const MAX_VOICE_FRAMES_PER_SEC: u32 = 60;

/// Computes 3D spatial distance attenuation (`gain` in `[0.0, 1.0]`) and stereo pan (`pan` in `[-1.0, 1.0]`)
/// for a speaker relative to a listener. Returns `None` if the speaker is out of audible range.
pub fn compute_spatial_voice(
    listener_pos: Vec3,
    listener_heading_deg: f32,
    speaker_pos: Vec3,
    mode: VoiceMode,
) -> Option<(f32, f32)> {
    let Some(max_range) = mode.max_range_meters() else {
        // Radio channel: full clarity, centered pan
        return Some((1.0, 0.0));
    };

    let dx = speaker_pos.x - listener_pos.x;
    let dy = speaker_pos.y - listener_pos.y;
    let dz = speaker_pos.z - listener_pos.z;
    let dist = (dx * dx + dy * dy + dz * dz).sqrt();
    if dist > max_range {
        return None;
    }

    let gain = (1.0 - (dist / max_range)).powf(1.5).clamp(0.0, 1.0);
    let horiz = (dx * dx + dy * dy).sqrt();
    let pan = if horiz < 0.05 {
        0.0
    } else {
        // GTA heading: 0 deg = +Y (North), 90 deg = -X (West); right vector = (cos(h), sin(h))
        let rad = listener_heading_deg.to_radians();
        let right_x = rad.cos();
        let right_y = rad.sin();
        ((dx / horiz) * right_x + (dy / horiz) * right_y).clamp(-1.0, 1.0)
    };

    Some((gain, pan))
}

#[derive(Default)]
pub struct VoiceRateLimiter {
    windows: Mutex<HashMap<Uuid, (Instant, u32)>>,
}

impl VoiceRateLimiter {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn allow_frame(&self, session_id: Uuid, payload_len: usize) -> bool {
        if payload_len == 0 || payload_len > MAX_VOICE_FRAME_BYTES {
            return false;
        }
        let mut g = self.windows.lock().unwrap();
        let now = Instant::now();
        let entry = g.entry(session_id).or_insert((now, 0));
        if now.duration_since(entry.0) >= Duration::from_secs(1) {
            *entry = (now, 1);
            return true;
        }
        entry.1 = entry.1.saturating_add(1);
        entry.1 <= MAX_VOICE_FRAMES_PER_SEC
    }

    pub fn remove_session(&self, session_id: Uuid) {
        self.windows.lock().unwrap().remove(&session_id);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn spatial_voice_attenuates_by_mode_and_computes_stereo_pan() {
        let listener = Vec3 { x: 0.0, y: 0.0, z: 0.0 };

        // Whisper range is 4m: 2m is audible, 5m is silent
        let (g_near, _) =
            compute_spatial_voice(listener, 0.0, Vec3 { x: 2.0, y: 0.0, z: 0.0 }, VoiceMode::Whisper)
                .expect("2m within whisper range");
        assert!(g_near > 0.2 && g_near < 0.6);
        assert!(compute_spatial_voice(
            listener,
            0.0,
            Vec3 { x: 5.0, y: 0.0, z: 0.0 },
            VoiceMode::Whisper
        )
        .is_none());

        // Speaker directly to the right (+X when facing North/0deg) -> pan == +1.0
        let (_, pan_right) =
            compute_spatial_voice(listener, 0.0, Vec3 { x: 5.0, y: 0.0, z: 0.0 }, VoiceMode::Normal)
                .unwrap();
        assert!((pan_right - 1.0).abs() < 1e-4);

        // Speaker directly to the left (-X) -> pan == -1.0
        let (_, pan_left) =
            compute_spatial_voice(listener, 0.0, Vec3 { x: -5.0, y: 0.0, z: 0.0 }, VoiceMode::Normal)
                .unwrap();
        assert!((pan_left + 1.0).abs() < 1e-4);

        // Radio ignores distance
        let (g_radio, pan_radio) = compute_spatial_voice(
            listener,
            0.0,
            Vec3 { x: 9999.0, y: 0.0, z: 0.0 },
            VoiceMode::Radio { channel: 911 },
        )
        .unwrap();
        assert_eq!(g_radio, 1.0);
        assert_eq!(pan_radio, 0.0);
    }
}
