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
  | { kind: "chat_line" } & ChatMessage
  | { kind: "character_list"; account_id: string; characters: CharacterDto[] }
  | { kind: "resource_ui"; resource: string; action: string; data: unknown }
  | { kind: "submit_chat"; text: string }
  | { kind: "request_select_character"; character_id: string }
  | { kind: "request_create_character"; first_name: string; last_name: string }
  | { kind: "set_focus"; has_focus: boolean; has_cursor: boolean };
