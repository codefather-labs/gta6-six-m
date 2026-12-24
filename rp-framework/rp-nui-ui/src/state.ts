import type { CharacterDto, ChatMessage, InventoryDto, NuiEnvelope } from "./protocol";

export interface NuiViewState {
  connected: boolean;
  adapterName: string;
  character: CharacterDto | null;
  inventory: InventoryDto | null;
  characterList: CharacterDto[];
  nearbyCount: number;
  pingMs: number;
  chatLog: ChatMessage[];
  inventoryOpen: boolean;
  debugOpen: boolean;
  ipcLog: string[];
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
    inventoryOpen: false,
    debugOpen: false,
    ipcLog: [],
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
