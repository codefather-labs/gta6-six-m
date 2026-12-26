import type {
  AdminPlayerSummaryDto,
  CharacterDto,
  ChatMessage,
  CustomSpawnPointDto,
  InventoryDto,
  KillFeedEntry,
  NuiEnvelope,
  ProjectedNameplateDto,
  ScoreboardPlayerDto,
} from "./protocol";

export type AdminSubmenu =
  | "main"
  | "player"
  | "world"
  | "vehicles"
  | "weapons"
  | "entities"
  | "relations"
  | "spawns";

export interface NuiViewState {
  connected: boolean;
  adapterName: string;
  character: CharacterDto | null;
  inventory: InventoryDto | null;
  characterList: CharacterDto[];
  nearbyCount: number;
  pingMs: number;
  chatLog: ChatMessage[];
  killFeed: KillFeedEntry[];
  scoreboard: ScoreboardPlayerDto[];
  scoreboardOpen: boolean;
  resourceFrames: Record<string, string>;
  nameplates: ProjectedNameplateDto[];
  voiceTalking: boolean;
  voiceMode: string;
  voiceSpeakers: string[];
  inventoryOpen: boolean;
  debugOpen: boolean;
  ipcLog: string[];
  /** Server-authoritative Layer-1 gate: when false, Admin Trainer DOM is never rendered. */
  isAdmin: boolean;
  adminMenuOpen: boolean;
  adminSubmenu: AdminSubmenu;
  adminSelectedIndex: number;
  adminTargetSessionId: string | null;
  adminPlayers: AdminPlayerSummaryDto[];
  adminSpawnPoints: CustomSpawnPointDto[];
  adminNotice: string | null;
  adminGodMode: boolean;
}

export function initialNuiState(): NuiViewState {
  return {
    connected: false,
    adapterName: "connecting...",
    character: null,
    inventory: null,
    characterList: [],
    nearbyCount: 0,
    pingMs: 0,
    chatLog: [],
    killFeed: [],
    scoreboard: [],
    scoreboardOpen: false,
    resourceFrames: {},
    nameplates: [],
    voiceTalking: false,
    voiceMode: "Normal",
    voiceSpeakers: [],
    inventoryOpen: false,
    debugOpen: false,
    ipcLog: [],
    isAdmin: false,
    adminMenuOpen: false,
    adminSubmenu: "main",
    adminSelectedIndex: 0,
    adminTargetSessionId: null,
    adminPlayers: [],
    adminSpawnPoints: [],
    adminNotice: null,
    adminGodMode: false,
  };
}

export function reduceNuiState(state: NuiViewState, msg: NuiEnvelope): NuiViewState {
  const nextLog = [...state.ipcLog.slice(-19), `${new Date().toLocaleTimeString()} ← ${msg.kind}`];
  switch (msg.kind) {
    case "hud_state":
      return {
        ...state,
        connected: msg.connected,
        adapterName: msg.adapter_name,
        character: msg.character,
        inventory: msg.inventory,
        nearbyCount: msg.nearby_count,
        pingMs: msg.ping_ms,
        ipcLog: nextLog,
      };
    case "chat_line":
      return {
        ...state,
        chatLog: [
          ...state.chatLog.slice(-49),
          {
            channel: msg.channel,
            sender_name: msg.sender_name,
            sender_character_id: msg.sender_character_id,
            text: msg.text,
            timestamp_ms: msg.timestamp_ms,
          },
        ],
        ipcLog: nextLog,
      };
    case "character_list":
      return {
        ...state,
        characterList: msg.characters,
        ipcLog: nextLog,
      };
    case "kill_feed":
      return {
        ...state,
        killFeed: [
          ...state.killFeed.slice(-5),
          {
            killer_entity_id: msg.killer_entity_id,
            killer_name: msg.killer_name,
            victim_entity_id: msg.victim_entity_id,
            victim_name: msg.victim_name,
            weapon_hash: msg.weapon_hash,
            headshot: msg.headshot,
            timestamp_ms: msg.timestamp_ms,
          },
        ],
        ipcLog: nextLog,
      };
    case "scoreboard":
      return {
        ...state,
        scoreboard: msg.players,
        ipcLog: nextLog,
      };
    case "mount_resource_frame":
      return {
        ...state,
        resourceFrames: { ...state.resourceFrames, [msg.resource]: msg.url },
        ipcLog: nextLog,
      };
    case "voice_state":
      return {
        ...state,
        voiceTalking: msg.talking,
        voiceMode: msg.mode,
        voiceSpeakers: msg.active_speakers,
        ipcLog: nextLog,
      };
    case "nameplates":
      return {
        ...state,
        nameplates: msg.entries,
        ipcLog: nextLog,
      };
    case "admin_state": {
      const grantedNow = !state.isAdmin && msg.is_admin;
      return {
        ...state,
        isAdmin: msg.is_admin,
        // Render trainer immediately when admin logs in; forcibly close & wipe if revoked
        adminMenuOpen: msg.is_admin ? (grantedNow ? true : state.adminMenuOpen) : false,
        adminPlayers: msg.is_admin ? msg.players : [],
        adminSpawnPoints: msg.is_admin ? msg.spawn_points : [],
        adminNotice: msg.is_admin ? (msg.last_notice ?? state.adminNotice) : null,
        ipcLog: nextLog,
      };
    }
    default:
      return {
        ...state,
        ipcLog: nextLog,
      };
  }
}

export function formatMoney(amount: number): string {
  return `$${amount.toLocaleString("en-US")}`;
}
