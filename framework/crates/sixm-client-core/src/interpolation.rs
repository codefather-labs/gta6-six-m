use sixm_protocol::{EntityTransform, Vec3};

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
    }
}
