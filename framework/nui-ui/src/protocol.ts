export interface Vec3 {
  x: number;
  y: number;
  z: number;
}

export interface EntityTransform {
  position: Vec3;
  velocity: Vec3;
  heading: number;
  on_foot: boolean;
  vehicle_id: number | null;
}

export interface CharacterDto {
  id: string;
  account_id: string;
  first_name: string;
  last_name: string;
  cash: number;
  bank: number;
  job_id: string;
  job_grade: number;
  health: number;
  armor: number;
  transform: EntityTransform;
}

export interface InventoryItemDto {
  item_id: string;
  label: string;
  quantity: number;
  weight_grams: number;
}

export interface InventoryDto {
  max_weight_grams: number;
  items: InventoryItemDto[];
}

export type ChatChannel = "local" | "me" | "do" | "ooc" | "system" | "private";

export interface ChatMessage {
  channel: ChatChannel;
  sender_name: string;
  sender_character_id: string | null;
  text: string;
  timestamp_ms: number;
}

export interface KillFeedEntry {
  killer_entity_id: string;
  killer_name: string;
  victim_entity_id: string;
  victim_name: string;
  weapon_hash: number;
  headshot: boolean;
  timestamp_ms: number;
}

export interface ScoreboardPlayerDto {
  entity_id: string;
  display_name: string;
  job_id: string;
  ping_ms: number;
}

export interface ProjectedNameplateDto {
  entity_id: string;
  display_name: string;
  screen_x: number;
  screen_y: number;
  distance_m: number;
  health: number;
  is_bot: boolean;
}

export interface CustomSpawnPointDto {
  id: string;
  name: string;
  category: string;
  position: Vec3;
  heading: number;
  created_by: string;
  created_at_ms: number;
}

export interface AdminPlayerSummaryDto {
  session_id: string;
  username: string;
  display_name: string;
  is_admin: boolean;
  health: number;
  armor: number;
  position: Vec3;
  heading: number;
}

export type AdminInvokeCommand =
  | { op: "set_weather"; weather: string }
  | { op: "set_clock"; hours: number; minutes: number; seconds: number }
  | { op: "set_invincible"; invincible: boolean }
  | { op: "set_health"; health: number; armor?: number | null }
  | { op: "set_wanted"; level: number }
  | { op: "set_money"; amount: number }
  | { op: "teleport"; position: Vec3; heading?: number | null }
  | { op: "spawn_vehicle"; model: string }
  | { op: "delete_vehicle" }
  | { op: "give_weapon"; weapon: string; ammo: number }
  | { op: "spawn_ground_weapon"; weapon: string }
  | { op: "spawn_object"; model: string; dynamic: boolean }
  | { op: "spawn_pickup"; pickup: string; amount: number }
  | { op: "spawn_ped"; species: string }
  | {
      op: "set_character_stats";
      max_health?: number | null;
      armour?: number | null;
      stamina_delta?: number | null;
      temperament?: number | null;
    }
  | { op: "set_relationship"; level?: number | null; state?: number | null }
  | {
      op: "save_spawn_point";
      name: string;
      category: string;
      position?: Vec3 | null;
      heading?: number | null;
    }
  | { op: "delete_spawn_point"; id: string }
  | { op: "teleport_to_spawn_point"; id: string }
  | { op: "refresh_admin_state" };

export type NuiEnvelope =
  | {
      kind: "hud_state";
      connected: boolean;
      adapter_name: string;
      character: CharacterDto | null;
      inventory: InventoryDto | null;
      nearby_count: number;
      ping_ms: number;
    }
  | ({ kind: "chat_line" } & ChatMessage)
  | { kind: "character_list"; account_id: string; characters: CharacterDto[] }
  | { kind: "resource_ui"; resource: string; action: string; data: unknown }
  | ({ kind: "kill_feed" } & KillFeedEntry)
  | { kind: "scoreboard"; players: ScoreboardPlayerDto[] }
  | { kind: "mount_resource_frame"; resource: string; url: string }
  | { kind: "voice_state"; talking: boolean; mode: string; active_speakers: string[] }
  | { kind: "nameplates"; entries: ProjectedNameplateDto[] }
  | {
      kind: "admin_state";
      is_admin: boolean;
      players: AdminPlayerSummaryDto[];
      spawn_points: CustomSpawnPointDto[];
      last_notice: string | null;
    }
  | {
      kind: "admin_invoke";
      target_session_id: string | null;
      command: AdminInvokeCommand;
    }
  | { kind: "submit_chat"; text: string }
  | { kind: "request_select_character"; character_id: string }
  | { kind: "request_create_character"; first_name: string; last_name: string }
  | { kind: "set_focus"; has_focus: boolean; has_cursor: boolean };
