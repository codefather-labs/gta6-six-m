pub mod backend;
pub mod interpolation;
pub mod ipc;
pub mod nameplates;
pub mod runtime;
pub mod voice;

pub use backend::{GameBackend, LocalPlayerSample};
pub use interpolation::{
    interpolate_transform, lerp_angle_deg, RemoteInterpolator, SnapshotBuffer, TimedSnapshot,
    DEFAULT_RENDER_DELAY_MS, MAX_EXTRAPOLATION_MS,
};
pub use ipc::{spawn_nui_ipc, NuiIpcHub, RunningNuiIpc};
pub use runtime::{
    start_client_runtime, ClientConfig, ClientError, ClientRuntimeHandle, ClientSnapshotState,
    SessionCommandVerifier,
};

#[cfg(test)]
mod tests {
    use super::*;
    use sixm_protocol::{EntityTransform, Vec3};

    #[test]
    fn interpolates_position_and_shortest_heading_arc() {
        let a = EntityTransform {
            position: Vec3 { x: 0.0, y: 0.0, z: 10.0 },
            velocity: Vec3::default(),
            heading: 350.0,
            on_foot: true,
            vehicle_id: None,
            seat_index: None,
        };
        let b = EntityTransform {
            position: Vec3 { x: 10.0, y: 20.0, z: 10.0 },
            velocity: Vec3::default(),
            heading: 10.0,
            on_foot: true,
            vehicle_id: None,
            seat_index: None,
        };
        let mid = interpolate_transform(&a, &b, 0.5);
        assert!((mid.position.x - 5.0).abs() < 1e-4);
        assert!((mid.position.y - 10.0).abs() < 1e-4);
        // Shortest arc from 350 deg to 10 deg passes through 0 deg
        assert!((mid.heading - 0.0).abs() < 1e-3 || (mid.heading - 360.0).abs() < 1e-3);
    }
}
