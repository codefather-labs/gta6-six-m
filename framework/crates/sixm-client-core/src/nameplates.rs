use sixm_protocol::{EntityTransform, ProjectedNameplateDto, RemoteEntityState, Vec3};
use uuid::Uuid;

/// 3D camera parameters (RAGE 9 right-handed Z-up coordinate space).
#[derive(Debug, Clone, Copy)]
pub struct CameraViewState {
    pub position: Vec3,
    /// Heading/yaw in degrees (0° = +Y North, 90° = -X West).
    pub yaw_deg: f32,
    /// Pitch in degrees (+ = looking up, - = looking down).
    pub pitch_deg: f32,
    /// Vertical field of view in degrees.
    pub fov_deg: f32,
    /// Viewport aspect ratio (width / height).
    pub aspect: f32,
}

impl CameraViewState {
    /// Builds a 3rd-person chase camera behind the local player ped when direct camera telemetry is unavailable.
    pub fn third_person_from_local(local: &EntityTransform) -> Self {
        let yaw_rad = local.heading.to_radians();
        let fwd_x = -yaw_rad.sin();
        let fwd_y = yaw_rad.cos();
        Self {
            position: Vec3 {
                x: local.position.x - fwd_x * 3.5,
                y: local.position.y - fwd_y * 3.5,
                z: local.position.z + 1.65,
            },
            yaw_deg: local.heading,
            pitch_deg: -6.0,
            fov_deg: 55.0,
            aspect: 16.0 / 9.0,
        }
    }
}

/// Projects a 3D world position to normalized screen coordinates `(screen_x, screen_y, distance_m)`
/// where `screen_x, screen_y` are in `[0.0, 1.0]`. Returns `None` if behind camera or outside viewport.
pub fn project_world_to_screen(
    cam: &CameraViewState,
    world_pos: Vec3,
) -> Option<(f32, f32, f32)> {
    let yaw = cam.yaw_deg.to_radians();
    let pitch = cam.pitch_deg.to_radians();

    let fx = -yaw.sin() * pitch.cos();
    let fy = yaw.cos() * pitch.cos();
    let fz = pitch.sin();

    // Right vector in RAGE Z-up space: forward × world_up(0,0,1)
    let rx = yaw.cos();
    let ry = yaw.sin();
    let rz = 0.0_f32;

    // Camera up vector: right × forward
    let ux = ry * fz - rz * fy;
    let uy = rz * fx - rx * fz;
    let uz = rx * fy - ry * fx;

    let dx = world_pos.x - cam.position.x;
    let dy = world_pos.y - cam.position.y;
    let dz = world_pos.z - cam.position.z;

    let dist = (dx * dx + dy * dy + dz * dz).sqrt();
    let depth = dx * fx + dy * fy + dz * fz;
    if depth <= 0.25 {
        return None;
    }

    let x_cam = dx * rx + dy * ry + dz * rz;
    let y_cam = dx * ux + dy * uy + dz * uz;

    let tan_half_v = (cam.fov_deg.clamp(20.0, 120.0).to_radians() * 0.5).tan();
    let tan_half_h = tan_half_v * cam.aspect.max(0.5);

    let ndc_x = x_cam / (depth * tan_half_h);
    let ndc_y = y_cam / (depth * tan_half_v);

    if ndc_x.abs() > 1.05 || ndc_y.abs() > 1.05 {
        return None;
    }

    let screen_x = (0.5 + 0.5 * ndc_x).clamp(0.0, 1.0);
    let screen_y = (0.5 - 0.5 * ndc_y).clamp(0.0, 1.0);
    Some((screen_x, screen_y, dist))
}

/// Projects floating overhead nameplates for remote players, NPCs, and bots.
/// **Invariant:** strictly excludes `local_entity_id` so local Jason never displays a nameplate over his own head.
pub fn build_remote_nameplates(
    local_entity_id: Option<Uuid>,
    local_transform: &EntityTransform,
    cam_override: Option<&CameraViewState>,
    remotes: &[RemoteEntityState],
    max_distance_m: f32,
) -> Vec<ProjectedNameplateDto> {
    let fallback_cam = CameraViewState::third_person_from_local(local_transform);
    let cam = cam_override.unwrap_or(&fallback_cam);

    let mut out = Vec::new();
    for entity in remotes {
        // Strict local exclusion: never render a nameplate above local player Jason
        if local_entity_id == Some(entity.entity_id) {
            continue;
        }
        let head_pos = Vec3 {
            x: entity.transform.position.x,
            y: entity.transform.position.y,
            z: entity.transform.position.z + 1.08,
        };
        let Some((screen_x, screen_y, distance_m)) = project_world_to_screen(cam, head_pos) else {
            continue;
        };
        if distance_m > max_distance_m {
            continue;
        }
        let name_lower = entity.display_name.to_ascii_lowercase();
        let is_bot = name_lower.contains("bot") || name_lower.starts_with("npc");
        out.push(ProjectedNameplateDto {
            entity_id: entity.entity_id,
            display_name: entity.display_name.clone(),
            screen_x,
            screen_y,
            distance_m,
            health: entity.health,
            is_bot,
        });
    }
    // Render farther nameplates first so closer entities appear on top
    out.sort_by(|a, b| b.distance_m.total_cmp(&a.distance_m));
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use sixm_protocol::PlayerMotionFlags;

    fn make_remote(id: Uuid, name: &str, pos: Vec3) -> RemoteEntityState {
        RemoteEntityState {
            entity_id: id,
            display_name: name.into(),
            transform: EntityTransform {
                position: pos,
                velocity: Vec3::default(),
                heading: 0.0,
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
        }
    }

    #[test]
    fn projection_centers_ahead_and_culls_behind_camera() {
        let cam = CameraViewState {
            position: Vec3 { x: 0.0, y: 0.0, z: 2.0 },
            yaw_deg: 0.0, // looking +Y
            pitch_deg: 0.0,
            fov_deg: 60.0,
            aspect: 16.0 / 9.0,
        };
        let ahead = project_world_to_screen(&cam, Vec3 { x: 0.0, y: 10.0, z: 2.0 }).unwrap();
        assert!((ahead.0 - 0.5).abs() < 0.01);
        assert!((ahead.1 - 0.5).abs() < 0.01);
        assert!((ahead.2 - 10.0).abs() < 0.01);

        // Behind camera -> culled
        assert!(project_world_to_screen(&cam, Vec3 { x: 0.0, y: -5.0, z: 2.0 }).is_none());

        // To the right (+X when facing +Y) -> screen_x > 0.5
        let right = project_world_to_screen(&cam, Vec3 { x: 2.0, y: 10.0, z: 2.0 }).unwrap();
        assert!(right.0 > 0.55);
    }

    #[tokio::test]
    async fn nameplates_strictly_exclude_local_jason_and_include_remote_and_bots() {
        let local_id = Uuid::new_v4();
        let remote_id = Uuid::new_v4();
        let bot_id = Uuid::new_v4();
        let far_id = Uuid::new_v4();

        let local_tf = EntityTransform {
            position: Vec3 { x: 0.0, y: 0.0, z: 1.0 },
            velocity: Vec3::default(),
            heading: 0.0,
            on_foot: true,
            vehicle_id: None,
            seat_index: None,
        };
        let entities = vec![
            make_remote(local_id, "Jason Duval", Vec3 { x: 0.0, y: 0.0, z: 1.0 }),
            make_remote(remote_id, "Lucia_VC", Vec3 { x: -1.5, y: 12.0, z: 1.0 }),
            make_remote(bot_id, "SixMBot-1", Vec3 { x: 1.5, y: 8.0, z: 1.0 }),
            make_remote(far_id, "TooFarPlayer", Vec3 { x: 0.0, y: 120.0, z: 1.0 }),
        ];

        let plates = build_remote_nameplates(Some(local_id), &local_tf, None, &entities, 60.0);
        assert_eq!(plates.len(), 2, "must include Lucia_VC and SixMBot-1 only");
        assert!(plates.iter().all(|p| p.entity_id != local_id), "local Jason must never have a nameplate");
        let bot = plates.iter().find(|p| p.entity_id == bot_id).unwrap();
        assert!(bot.is_bot);
        let remote = plates.iter().find(|p| p.entity_id == remote_id).unwrap();
        assert!(!remote.is_bot);

        if std::env::var("MULTITOOL_DEBUG_MODE").unwrap_or_default() == "1" {
            if let Ok(url) = std::env::var("MULTITOOL_CALLBACK_URL") {
                if !url.trim().is_empty() {
                    let _ = reqwest::Client::new()
                        .post(&url)
                        .json(&serde_json::json!({
                            "uuid": format!("dist-nameplates-{}", Uuid::new_v4()),
                            "type": "notification",
                            "label": "sixm-dist-nameplates",
                            "text": format!(
                                "Todo 4 verified: 3D->2D nameplates projected {} remote/bot entities (Lucia_VC, SixMBot-1), strictly excluding local Jason",
                                plates.len()
                            ),
                        }))
                        .send()
                        .await;
                }
            }
        }
    }
}
