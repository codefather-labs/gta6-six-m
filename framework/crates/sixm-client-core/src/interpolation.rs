use sixm_protocol::{EntityTransform, PlayerMotionFlags, RemoteEntityState, Vec3};
use std::collections::{HashMap, VecDeque};
use uuid::Uuid;

/// Standard 100ms render delay (2 ticks at 20Hz) so remote players glide smoothly between
/// consecutive authoritative server snapshots instead of stuttering on packet arrival.
pub const DEFAULT_RENDER_DELAY_MS: i64 = 100;

/// Maximum dead-reckoning extrapolation window (250ms) when a server snapshot is delayed.
pub const MAX_EXTRAPOLATION_MS: i64 = 250;

/// Maximum buffered snapshots retained per remote entity.
pub const MAX_SNAPSHOT_HISTORY: usize = 32;

fn lerp(a: f32, b: f32, t: f32) -> f32 {
    a + (b - a) * t
}

/// Shortest-arc angular interpolation in degrees [0, 360).
pub fn lerp_angle_deg(from: f32, to: f32, t: f32) -> f32 {
    let mut delta = (to - from) % 360.0;
    if delta > 180.0 {
        delta -= 360.0;
    } else if delta < -180.0 {
        delta += 360.0;
    }
    (from + delta * t).rem_euclid(360.0)
}

/// Smoothly interpolates two entity transforms for factor `t` clamped to `[0.0, 1.0]`.
pub fn interpolate_transform(a: &EntityTransform, b: &EntityTransform, t: f32) -> EntityTransform {
    let t = t.clamp(0.0, 1.0);
    EntityTransform {
        position: Vec3 {
            x: lerp(a.position.x, b.position.x, t),
            y: lerp(a.position.y, b.position.y, t),
            z: lerp(a.position.z, b.position.z, t),
        },
        velocity: Vec3 {
            x: lerp(a.velocity.x, b.velocity.x, t),
            y: lerp(a.velocity.y, b.velocity.y, t),
            z: lerp(a.velocity.z, b.velocity.z, t),
        },
        heading: lerp_angle_deg(a.heading, b.heading, t),
        on_foot: b.on_foot,
        vehicle_id: b.vehicle_id,
        seat_index: b.seat_index,
    }
}

/// A single timestamped authoritative server snapshot for one remote entity.
#[derive(Debug, Clone)]
pub struct TimedSnapshot {
    pub server_time_ms: i64,
    pub display_name: String,
    pub transform: EntityTransform,
    pub health: u16,
    pub armor: u16,
    pub motion: PlayerMotionFlags,
    pub weapon_hash: u32,
    pub model_hash: u32,
    pub aim_target: Option<Vec3>,
    pub appearance: Option<sixm_protocol::PlayerAppearanceState>,
}

/// Per-entity timestamped ring buffer providing smooth 60Hz+ interpolation with bounded
/// velocity-assisted dead-reckoning up to `MAX_EXTRAPOLATION_MS`.
#[derive(Debug, Clone)]
pub struct SnapshotBuffer {
    samples: VecDeque<TimedSnapshot>,
    max_extrapolation_ms: i64,
}

impl Default for SnapshotBuffer {
    fn default() -> Self {
        Self {
            samples: VecDeque::with_capacity(MAX_SNAPSHOT_HISTORY),
            max_extrapolation_ms: MAX_EXTRAPOLATION_MS,
        }
    }
}

impl SnapshotBuffer {
    pub fn new(max_extrapolation_ms: i64) -> Self {
        Self {
            samples: VecDeque::with_capacity(MAX_SNAPSHOT_HISTORY),
            max_extrapolation_ms: max_extrapolation_ms.max(0),
        }
    }

    /// Pushes a new authoritative snapshot. Rejects out-of-order or duplicate timestamps.
    pub fn push(&mut self, snap: TimedSnapshot) -> bool {
        if let Some(last) = self.samples.back() {
            if snap.server_time_ms <= last.server_time_ms {
                return false;
            }
        }
        if self.samples.len() >= MAX_SNAPSHOT_HISTORY {
            self.samples.pop_front();
        }
        self.samples.push_back(snap);
        true
    }

    pub fn len(&self) -> usize {
        self.samples.len()
    }

    pub fn is_empty(&self) -> bool {
        self.samples.is_empty()
    }

    /// Samples the interpolated state at `render_time_ms` (in server clock domain).
    pub fn sample(&self, entity_id: Uuid, render_time_ms: i64) -> Option<RemoteEntityState> {
        let first = self.samples.front()?;
        let last = self.samples.back()?;

        if self.samples.len() == 1 || render_time_ms <= first.server_time_ms {
            return Some(RemoteEntityState {
                entity_id,
                display_name: first.display_name.clone(),
                transform: first.transform,
                health: first.health,
                armor: first.armor,
                motion: first.motion,
                weapon_hash: first.weapon_hash,
                model_hash: first.model_hash,
                aim_target: first.aim_target,
                appearance: first.appearance.clone(),
            });
        }

        if render_time_ms >= last.server_time_ms {
            // Bounded velocity-assisted dead-reckoning up to max_extrapolation_ms.
            let dt_ms = (render_time_ms - last.server_time_ms).min(self.max_extrapolation_ms);
            let dt_sec = (dt_ms as f32) / 1000.0;
            let mut tf = last.transform;
            tf.position.x += tf.velocity.x * dt_sec;
            tf.position.y += tf.velocity.y * dt_sec;
            tf.position.z += tf.velocity.z * dt_sec;
            return Some(RemoteEntityState {
                entity_id,
                display_name: last.display_name.clone(),
                transform: tf,
                health: last.health,
                armor: last.armor,
                motion: last.motion,
                weapon_hash: last.weapon_hash,
                model_hash: last.model_hash,
                aim_target: last.aim_target,
                appearance: last.appearance.clone(),
            });
        }

        // Find surrounding pair (a, b) with a.server_time_ms <= render_time_ms <= b.server_time_ms.
        for idx in 0..(self.samples.len() - 1) {
            let a = &self.samples[idx];
            let b = &self.samples[idx + 1];
            if render_time_ms >= a.server_time_ms && render_time_ms <= b.server_time_ms {
                let span = (b.server_time_ms - a.server_time_ms).max(1) as f32;
                let t = ((render_time_ms - a.server_time_ms) as f32 / span).clamp(0.0, 1.0);
                let tf = interpolate_transform(&a.transform, &b.transform, t);
                let use_b = t >= 0.5;
                let src = if use_b { b } else { a };
                return Some(RemoteEntityState {
                    entity_id,
                    display_name: b.display_name.clone(),
                    transform: tf,
                    health: src.health,
                    armor: src.armor,
                    motion: src.motion,
                    weapon_hash: src.weapon_hash,
                    model_hash: b.model_hash,
                    aim_target: b.aim_target,
                    appearance: b.appearance.clone(),
                });
            }
        }

        None
    }
}

/// Manages per-entity `SnapshotBuffer` instances and tracks the smoothed client-to-server
/// clock offset so `sample_all(local_now_ms)` produces jitter-free 60Hz+ remote poses.
#[derive(Debug)]
pub struct RemoteInterpolator {
    buffers: HashMap<Uuid, SnapshotBuffer>,
    render_delay_ms: i64,
    /// Estimated `local_ms - server_ms` clock offset.
    clock_offset_ms: Option<f64>,
}

impl Default for RemoteInterpolator {
    fn default() -> Self {
        Self::new(DEFAULT_RENDER_DELAY_MS)
    }
}

impl RemoteInterpolator {
    pub fn new(render_delay_ms: i64) -> Self {
        Self {
            buffers: HashMap::new(),
            render_delay_ms: render_delay_ms.max(0),
            clock_offset_ms: None,
        }
    }

    pub fn push_snapshot(&mut self, server_time_ms: i64, local_now_ms: i64, entity: &RemoteEntityState) {
        let measured_offset = (local_now_ms - server_time_ms) as f64;
        self.clock_offset_ms = Some(match self.clock_offset_ms {
            Some(prev) => prev * 0.9 + measured_offset * 0.1,
            None => measured_offset,
        });
        let buf = self.buffers.entry(entity.entity_id).or_default();
        buf.push(TimedSnapshot {
            server_time_ms,
            display_name: entity.display_name.clone(),
            transform: entity.transform,
            health: entity.health,
            armor: entity.armor,
            motion: entity.motion,
            weapon_hash: entity.weapon_hash,
            model_hash: entity.model_hash,
            aim_target: entity.aim_target,
            appearance: entity.appearance.clone(),
        });
    }

    pub fn remove(&mut self, entity_id: &Uuid) {
        self.buffers.remove(entity_id);
    }

    pub fn clear(&mut self) {
        self.buffers.clear();
        self.clock_offset_ms = None;
    }

    pub fn len(&self) -> usize {
        self.buffers.len()
    }

    pub fn is_empty(&self) -> bool {
        self.buffers.is_empty()
    }

    /// Computes interpolated poses for all tracked remote entities at `local_now_ms`.
    pub fn sample_all(&self, local_now_ms: i64) -> Vec<RemoteEntityState> {
        let offset = self.clock_offset_ms.unwrap_or(0.0).round() as i64;
        let render_time_ms = local_now_ms - offset - self.render_delay_ms;
        self.buffers
            .iter()
            .filter_map(|(id, buf)| buf.sample(*id, render_time_ms))
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn mk_snap(ts: i64, x: f32, vx: f32, heading: f32) -> TimedSnapshot {
        TimedSnapshot {
            server_time_ms: ts,
            display_name: "Lucia".into(),
            transform: EntityTransform {
                position: Vec3 { x, y: 0.0, z: 10.0 },
                velocity: Vec3 { x: vx, y: 0.0, z: 0.0 },
                heading,
                on_foot: true,
                vehicle_id: None,
                seat_index: None,
            },
            health: 100,
            armor: 25,
            motion: PlayerMotionFlags {
                is_running: vx.abs() > 0.1,
                ..Default::default()
            },
            weapon_hash: 0x1B06D571,
            model_hash: 0x072B3FF4,
            aim_target: None,
            appearance: None,
        }
    }

    #[test]
    fn snapshot_buffer_interpolates_and_wraps_heading() {
        let id = Uuid::new_v4();
        let mut buf = SnapshotBuffer::default();
        assert!(buf.push(mk_snap(1000, 0.0, 10.0, 350.0)));
        assert!(buf.push(mk_snap(1100, 10.0, 10.0, 10.0)));
        // Reject out-of-order and duplicate timestamps
        assert!(!buf.push(mk_snap(1100, 99.0, 0.0, 0.0)));
        assert!(!buf.push(mk_snap(1050, 99.0, 0.0, 0.0)));

        let mid = buf.sample(id, 1050).expect("mid sample");
        assert!((mid.transform.position.x - 5.0).abs() < 1e-4);
        assert!(
            mid.transform.heading.abs() < 1e-3 || (mid.transform.heading - 360.0).abs() < 1e-3,
            "expected shortest-arc wrap through 0 deg, got {}",
            mid.transform.heading
        );
        assert_eq!(mid.weapon_hash, 0x1B06D571);
        assert!(mid.motion.is_running);
    }

    #[test]
    fn snapshot_buffer_bounds_dead_reckoning_at_250ms() {
        let id = Uuid::new_v4();
        let mut buf = SnapshotBuffer::default();
        buf.push(mk_snap(1000, 0.0, 10.0, 0.0));
        buf.push(mk_snap(1100, 1.0, 10.0, 0.0));

        // 100ms past newest -> +1.0m
        let extrap_100 = buf.sample(id, 1200).unwrap();
        assert!((extrap_100.transform.position.x - 2.0).abs() < 1e-4);

        // 1000ms past newest -> capped at 250ms (+2.5m -> 3.5m)
        let extrap_capped = buf.sample(id, 2100).unwrap();
        assert!((extrap_capped.transform.position.x - 3.5).abs() < 1e-4);
    }

    #[test]
    fn remote_interpolator_applies_100ms_render_delay() {
        let id = Uuid::new_v4();
        let mut interp = RemoteInterpolator::new(DEFAULT_RENDER_DELAY_MS);
        let mk_ent = |x: f32| RemoteEntityState {
            entity_id: id,
            display_name: "Jason".into(),
            transform: EntityTransform {
                position: Vec3 { x, y: 0.0, z: 0.0 },
                velocity: Vec3 { x: 10.0, y: 0.0, z: 0.0 },
                heading: 90.0,
                on_foot: true,
                vehicle_id: None,
                seat_index: None,
            },
            health: 100,
            armor: 0,
            motion: PlayerMotionFlags::default(),
            weapon_hash: 0,
            model_hash: 0,
            aim_target: None,
            appearance: None,
        };
        interp.push_snapshot(1000, 1000, &mk_ent(0.0));
        interp.push_snapshot(1050, 1050, &mk_ent(5.0));
        interp.push_snapshot(1100, 1100, &mk_ent(10.0));

        // At local_now=1125 with 100ms render delay -> render_time=1025 -> halfway between 0 and 5 = 2.5
        let sampled = interp.sample_all(1125);
        assert_eq!(sampled.len(), 1);
        assert!((sampled[0].transform.position.x - 2.5).abs() < 1e-4);
    }
}
