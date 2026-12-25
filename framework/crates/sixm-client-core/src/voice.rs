use sixm_protocol::VoiceMode;
use std::collections::HashMap;
use std::sync::Mutex;
use uuid::Uuid;

#[derive(Debug, Clone, PartialEq)]
pub struct PlaybackVoiceFrame {
    pub speaker_id: Uuid,
    pub speaker_name: String,
    pub gain: f32,
    pub pan: f32,
    pub seq: u32,
    pub codec: String,
    pub payload: Vec<u8>,
}

/// Hexagonal audio device port for Proximity VoIP capture & spatial playback (CON-1).
pub trait VoiceAudioDevice: Send + Sync + 'static {
    fn device_name(&self) -> &'static str;
    fn play_spatial_frame(&self, frame: PlaybackVoiceFrame);
}

#[derive(Default)]
pub struct MockAudioDevice {
    played: Mutex<Vec<PlaybackVoiceFrame>>,
}

impl MockAudioDevice {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn played_frames(&self) -> Vec<PlaybackVoiceFrame> {
        self.played.lock().unwrap().clone()
    }
}

impl VoiceAudioDevice for MockAudioDevice {
    fn device_name(&self) -> &'static str {
        "mock-wasapi-opus"
    }

    fn play_spatial_frame(&self, frame: PlaybackVoiceFrame) {
        self.played.lock().unwrap().push(frame);
    }
}

/// Client-side Proximity VoIP state machine (Push-To-Talk `N`, mode cycling, radio channel, active speakers).
pub struct VoiceClientEngine<D: VoiceAudioDevice> {
    device: D,
    ptt_active: bool,
    mode: VoiceMode,
    radio_channel: Option<u32>,
    next_seq: u32,
    active_speakers: HashMap<Uuid, String>,
}

impl<D: VoiceAudioDevice> VoiceClientEngine<D> {
    pub fn new(device: D) -> Self {
        Self {
            device,
            ptt_active: false,
            mode: VoiceMode::Normal,
            radio_channel: None,
            next_seq: 1,
            active_speakers: HashMap::new(),
        }
    }

    pub fn set_ptt_active(&mut self, active: bool) {
        self.ptt_active = active;
    }

    pub fn is_ptt_active(&self) -> bool {
        self.ptt_active
    }

    pub fn mode(&self) -> VoiceMode {
        self.mode
    }

    pub fn cycle_proximity_mode(&mut self) -> VoiceMode {
        self.mode = match self.mode {
            VoiceMode::Whisper => VoiceMode::Normal,
            VoiceMode::Normal => VoiceMode::Shout,
            VoiceMode::Shout => VoiceMode::Whisper,
            VoiceMode::Radio { .. } => VoiceMode::Normal,
        };
        self.mode
    }

    pub fn set_radio_channel(&mut self, channel: Option<u32>) {
        self.radio_channel = channel;
        if let Some(ch) = channel {
            self.mode = VoiceMode::Radio { channel: ch };
        } else if matches!(self.mode, VoiceMode::Radio { .. }) {
            self.mode = VoiceMode::Normal;
        }
    }

    pub fn next_seq(&mut self) -> u32 {
        let s = self.next_seq;
        self.next_seq = self.next_seq.wrapping_add(1);
        s
    }

    pub fn handle_incoming_frame(&mut self, frame: PlaybackVoiceFrame) {
        self.active_speakers
            .insert(frame.speaker_id, frame.speaker_name.clone());
        self.device.play_spatial_frame(frame);
    }

    pub fn active_speaker_names(&self) -> Vec<String> {
        let mut names: Vec<String> = self.active_speakers.values().cloned().collect();
        names.sort();
        names
    }

    pub fn device(&self) -> &D {
        &self.device
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn voice_client_engine_handles_ptt_mode_cycle_and_spatial_playback() {
        let mut engine = VoiceClientEngine::new(MockAudioDevice::new());
        assert!(!engine.is_ptt_active());
        assert_eq!(engine.mode(), VoiceMode::Normal);

        engine.set_ptt_active(true);
        assert!(engine.is_ptt_active());
        assert_eq!(engine.cycle_proximity_mode(), VoiceMode::Shout);
        assert_eq!(engine.cycle_proximity_mode(), VoiceMode::Whisper);

        let speaker_id = Uuid::new_v4();
        engine.handle_incoming_frame(PlaybackVoiceFrame {
            speaker_id,
            speaker_name: "Lucia".into(),
            gain: 0.75,
            pan: -0.5,
            seq: 1,
            codec: "opus".into(),
            payload: vec![1, 2, 3, 4],
        });
        assert_eq!(engine.active_speaker_names(), vec!["Lucia"]);
        assert_eq!(engine.device().played_frames().len(), 1);
    }
}
