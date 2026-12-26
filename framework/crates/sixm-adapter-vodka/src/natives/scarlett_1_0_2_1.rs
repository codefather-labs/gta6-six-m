use crate::natives::context::{Gta6NativeCallCtx, NativeContext, NativeHandler, NativeInvoker};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum NativeId {
    PlayerId,
    PlayerPedId,
    SetPlayerControl,
    SetPlayerModel,
    SetPlayerInvincible,
    GetEntityCoords,
    GetEntityHeading,
    GetEntityHealth,
    GetEntityModel,
    SetEntityCoordsNoOffset,
    SetEntityHeading,
    SetEntityVelocity,
    SetEntityInvincible,
    FreezeEntityPosition,
    SetEntityAsMissionEntity,
    DeleteEntity,
    RequestModel,
    HasModelLoaded,
    SetModelAsNoLongerNeeded,
    LoadSceneStart,
    CreatePed64,
    CreatePedWithFlags,
    ClonePedAsync,
    SetBlockingOfNonTemporaryEvents,
    ClearPedTasksImmediately,
    GetHashKey,
    GetPedArmourOnBodyPart,
    RenderScriptCams,
    IsScreenFadedOut,
    RevokeScreenFadeOut,
    IsCutscenePlaying,
    ScriptThreadIteratorReset,
    ScriptThreadIteratorGetNextThreadId,
    GetNameOfScriptWithThisId,
    TerminateThread,
    IsPedRagdoll,
    IsPedSwimming,
    IsEntityInAir,
    IsPedStill,
    IsPedStopped,
    IsPedShooting,
    IsPedInAnyVehicle,
    IsPedJumping,
    IsPedRunning,
    IsPedSprinting,
    GetClockHours,
    GetClockMinutes,
    GetClockSeconds,
    GetPlayerWantedLevel,
    GetVehicleBodyHealth,
    GetVehicleEngineHealth,
    GetCurrentPedWeapon,
    GetBestPedWeapon,
    SetEntityHealth,
    ApplyDamageToPed,
    SetClockTime,
    AdvanceClockTimeTo,
    SetCurrentPedWeapon,
    ClearPlayerWantedLevel,
    SetDisablePlayerWantedLevel,
    SetMaxWantedLevel2,
    TaskJump,
    SetPedIntoVehicle,
    // Vehicle Spawn & Tuning (journal#64, journal#157)
    VehicleIsValidModelHash,
    IsThisModelACar,
    IsThisModelABike,
    IsThisModelABicycle,
    IsThisModelAQuadbike,
    IsThisModelABoat,
    IsThisModelAHeli,
    IsThisModelAPlane,
    IsThisModelABus,
    CreateVehicleAsync,
    DeleteVehicle,
    SetVehicleModKit,
    SetVehicleLivery,
    SetVehicleOnGroundProperly,
    // Weapon Collections & Attachments (journal#64, journal#158)
    GiveWeaponCollectionToPed,
    GiveWeaponToPedWithOptions,
    CreateWeaponObjectAsync,
    MakePedDropWeapon,
    CanWeaponGuidAcceptComponent,
    AddWeaponObjectComponents,
    // Interactive World Objects & Pickups (journal#159)
    CreateObject,
    CreatePickup,
    CreateKitObjectAsync,
    // Apparel / Outfit Collections (journal#64)
    CopyPedOutfitToCollection,
    InsertOutfitCollectionItem,
    RemoveConflictingOutfitCollectionItems,
    ForceApplyOutfitFromCollectionToPed,
    ReleaseOutfitCollection,
    // Catch-All Unknown Game Event Discovery Tap (journal#37, journal#64)
    GetNumberOfEvents,
    GetEventData,
    GetEventExists,
    // Cash & Character State (journal#63, journal#64)
    GetPedMoney,
    SetPedMoney,
    // Mission & Story Suppression (CON-4, journal#69)
    SetMissionFlag,
    RequestThreadExit,
    SetNoLoadingScreen,
    SetMissionHudListVisible,
    SetMissionHudNotificationVisible,
    ReleaseMissionHud,
    SetObjectiveBlipActive,
    SetBlipTypeEnabled,
    SetStoryCharacterTemperamentSuppressed,
    // Mobile Phone & SMS (journal#70)
    IsPedMobilePhoneActive,
    CanPedUseMobilePhone,
    GetMobilePhoneStateForPed,
    SetMobilePhoneStateForPed,
    GetPlayerMobilePhoneMode,
    SetPlayerMobilePhoneMode,
    GetMobilePhoneModelForPed,
    DestroyMobilePhoneForPed,
    GetTextMessageSlotCount,
    // Model Validation & Streaming (journal#159, journal#160)
    IsModelValid,
    IsModelAPed,
    IsModelInCdimage,
    // Character Stats & Protagonist / Inter-Character Relationships (journal#161)
    GetRelationshipValue,
    SetRelationshipValue,
    GetRelationshipState,
    SetRelationshipState,
    GetRelationshipTier,
    SetPerscharRelationshipScore,
    SetRelationshipBetweenGroups,
    SetStoryCharacterTemperamentValue,
    GetStoryCharacterTemperamentValue,
    SetPedMaxHealth,
    ForceSetPedArmourOnBodyPart,
    ChangePedStamina,
    StatIdSetInt,
    StatIdGetInt,
    // Player Model / Skin Swap (PLAYER::CHANGE_PLAYER_PED; SetPlayerModel declared above)
    ChangePlayerPed,
}

#[derive(Debug, Clone, Copy)]
pub struct NativeEntry {
    pub id: NativeId,
    pub name: &'static str,
    pub hash: u64,
    pub rva: u32,
}

/// 60 binary-verified RAGE 9 native handler RVAs for `Game/game_scarlett_master.exe` (`1.0.2.1`,
/// SHA-256 `e95020b2fa4a721db3df59fdecf75621730ac559d8835252f6c3b658d5a08993`).
pub const SCARLETT_1_0_2_1_NATIVES: &[NativeEntry] = &[
    NativeEntry { id: NativeId::PlayerId, name: "PLAYER::PLAYER_ID", hash: 0xBE0F39BFDF49C015, rva: 0x022D_3120 },
    NativeEntry { id: NativeId::PlayerPedId, name: "PLAYER::PLAYER_PED_ID", hash: 0x6471F11FF69D8A77, rva: 0x0450_4480 },
    NativeEntry { id: NativeId::SetPlayerControl, name: "PLAYER::SET_PLAYER_CONTROL", hash: 0xD9EE36D7A7D55161, rva: 0x0450_7D60 },
    NativeEntry { id: NativeId::SetPlayerModel, name: "PLAYER::SET_PLAYER_MODEL", hash: 0x895CEAF912BFC7FF, rva: 0x044F_CDC0 },
    NativeEntry { id: NativeId::SetPlayerInvincible, name: "PLAYER::SET_PLAYER_INVINCIBLE", hash: 0x7FB384F8DD8F14DF, rva: 0x0450_8020 },
    NativeEntry { id: NativeId::GetEntityCoords, name: "ENTITY::GET_ENTITY_COORDS", hash: 0x6C660BB25792A0F9, rva: 0x03C0_9D00 },
    NativeEntry { id: NativeId::GetEntityHeading, name: "ENTITY::GET_ENTITY_HEADING", hash: 0x91D0AAF83DCF226A, rva: 0x03C0_9ED0 },
    NativeEntry { id: NativeId::GetEntityHealth, name: "ENTITY::GET_ENTITY_HEALTH", hash: 0x158C3F087DC97878, rva: 0x03C0_9F50 },
    NativeEntry { id: NativeId::GetEntityModel, name: "ENTITY::GET_ENTITY_MODEL", hash: 0x6DEF2C9A2589560C, rva: 0x03C0_A460 },
    NativeEntry { id: NativeId::SetEntityCoordsNoOffset, name: "ENTITY::SET_ENTITY_COORDS_NO_OFFSET", hash: 0x53E25C7ADC65CCAE, rva: 0x03C1_36D0 },
    NativeEntry { id: NativeId::SetEntityHeading, name: "ENTITY::SET_ENTITY_HEADING", hash: 0xBA3B9AE430D463F9, rva: 0x03C1_3B80 },
    NativeEntry { id: NativeId::SetEntityVelocity, name: "ENTITY::SET_ENTITY_VELOCITY", hash: 0x91692E90E3664484, rva: 0x03C1_4F10 },
    NativeEntry { id: NativeId::SetEntityInvincible, name: "ENTITY::SET_ENTITY_INVINCIBLE", hash: 0x3BD903475A3C78C9, rva: 0x03C1_4370 },
    NativeEntry { id: NativeId::FreezeEntityPosition, name: "ENTITY::FREEZE_ENTITY_POSITION", hash: 0x294E68AB82610485, rva: 0x03C0_8A00 },
    NativeEntry { id: NativeId::SetEntityAsMissionEntity, name: "ENTITY::SET_ENTITY_AS_MISSION_ENTITY", hash: 0xF7D1A79123E63D77, rva: 0x03C1_2F00 },
    NativeEntry { id: NativeId::DeleteEntity, name: "ENTITY::DELETE_ENTITY", hash: 0x42E65B68B32C7387, rva: 0x03C0_6FF0 },
    NativeEntry { id: NativeId::RequestModel, name: "STREAMING::REQUEST_MODEL", hash: 0x9DB903CF05D701C5, rva: 0x0446_1060 },
    NativeEntry { id: NativeId::HasModelLoaded, name: "STREAMING::HAS_MODEL_LOADED", hash: 0x622A2E49ED7C4747, rva: 0x0446_95E0 },
    NativeEntry { id: NativeId::SetModelAsNoLongerNeeded, name: "STREAMING::SET_MODEL_AS_NO_LONGER_NEEDED", hash: 0xD742B065B5269106, rva: 0x0446_0770 },
    NativeEntry { id: NativeId::LoadSceneStart, name: "STREAMING::LOAD_SCENE_START", hash: 0x1C49648FC78528B6, rva: 0x0446_07C0 },
    NativeEntry { id: NativeId::CreatePed64, name: "PED::_CREATE_PED_64", hash: 0xC3A8018F37C83A00, rva: 0x04BC_8DC0 },
    NativeEntry { id: NativeId::CreatePedWithFlags, name: "PED::_CREATE_PED_WITH_FLAGS", hash: 0x0565F19B487129C6, rva: 0x04BC_9040 },
    NativeEntry { id: NativeId::ClonePedAsync, name: "PED::_CLONE_PED_ASYNC", hash: 0x8028290CFD9E5C58, rva: 0x04BC_8A50 },
    NativeEntry { id: NativeId::SetBlockingOfNonTemporaryEvents, name: "PED::SET_BLOCKING_OF_NON_TEMPORARY_EVENTS", hash: 0x9268240B607556B2, rva: 0x04BD_5CB0 },
    NativeEntry { id: NativeId::ClearPedTasksImmediately, name: "TASK::CLEAR_PED_TASKS_IMMEDIATELY", hash: 0x834CDF67555CB075, rva: 0x044B_D5C0 },
    NativeEntry { id: NativeId::GetHashKey, name: "MISC::GET_HASH_KEY", hash: 0x36D40BF6D8EA1B16, rva: 0x03E8_5A60 },
    NativeEntry { id: NativeId::GetPedArmourOnBodyPart, name: "PED::_GET_PED_ARMOUR_ON_BODY_PART", hash: 0x8A0D044446E8FB87, rva: 0x04BC_B960 },
    NativeEntry { id: NativeId::RenderScriptCams, name: "CAMERA::RENDER_SCRIPT_CAMS", hash: 0x1B6BD1B0CCD7EE98, rva: 0x03CD_5EE0 },
    NativeEntry { id: NativeId::IsScreenFadedOut, name: "CAMERA::IS_SCREEN_FADED_OUT", hash: 0x20D007B80AB8D37F, rva: 0x03CD_4910 },
    NativeEntry { id: NativeId::RevokeScreenFadeOut, name: "CAMERA::_REVOKE_SCREEN_FADE_OUT", hash: 0x4CEEDCC24AA10604, rva: 0x03CD_6350 },
    NativeEntry { id: NativeId::IsCutscenePlaying, name: "ANIMSCENE::_IS_CUTSCENE_PLAYING", hash: 0x5729033625EDA6F2, rva: 0x04BF_56C0 },
    NativeEntry { id: NativeId::ScriptThreadIteratorReset, name: "SCRIPT::SCRIPT_THREAD_ITERATOR_RESET", hash: 0x232797B2C6C7D147, rva: 0x0446_1FA0 },
    NativeEntry { id: NativeId::ScriptThreadIteratorGetNextThreadId, name: "SCRIPT::SCRIPT_THREAD_ITERATOR_GET_NEXT_THREAD_ID", hash: 0x817C8283C31C04E9, rva: 0x0446_1F50 },
    NativeEntry { id: NativeId::GetNameOfScriptWithThisId, name: "SCRIPT::GET_NAME_OF_SCRIPT_WITH_THIS_ID", hash: 0xCA4D7C2F8DB34762, rva: 0x0445_E410 },
    NativeEntry { id: NativeId::TerminateThread, name: "SCRIPT::TERMINATE_THREAD", hash: 0xBF15E5AD7812AD51, rva: 0x0446_8B10 },
    NativeEntry { id: NativeId::IsPedRagdoll, name: "PED::IS_PED_RAGDOLL", hash: 0xA7E3A4AAB81B1688, rva: 0x04BD_1410 },
    NativeEntry { id: NativeId::IsPedSwimming, name: "PED::IS_PED_SWIMMING", hash: 0xED6A4B3D621CD89C, rva: 0x04BD_1AB0 },
    NativeEntry { id: NativeId::IsEntityInAir, name: "ENTITY::IS_ENTITY_IN_AIR", hash: 0xB68DFF497791C813, rva: 0x03C0_DED0 },
    NativeEntry { id: NativeId::IsPedStill, name: "TASK::IS_PED_STILL", hash: 0x1070FE7F53D6DAC1, rva: 0x044C_0940 },
    NativeEntry { id: NativeId::IsPedStopped, name: "PED::IS_PED_STOPPED", hash: 0x0B475DEBACF6BB09, rva: 0x04BD_19B0 },
    NativeEntry { id: NativeId::IsPedShooting, name: "PED::IS_PED_SHOOTING", hash: 0x32F80E5ECB9E97D7, rva: 0x04BD_1930 },
    NativeEntry { id: NativeId::IsPedInAnyVehicle, name: "PED::IS_PED_IN_ANY_VEHICLE", hash: 0xE2DA35F466854298, rva: 0x04BF_5E90 },
    NativeEntry { id: NativeId::IsPedJumping, name: "PED::IS_PED_JUMPING", hash: 0xFF5F4068312543A6, rva: 0x04BD_0EA0 },
    NativeEntry { id: NativeId::IsPedRunning, name: "TASK::IS_PED_RUNNING", hash: 0xE890D75D3AD79003, rva: 0x044C_1430 },
    NativeEntry { id: NativeId::IsPedSprinting, name: "TASK::IS_PED_SPRINTING", hash: 0xD3F03E97A81BA832, rva: 0x044C_14B0 },
    NativeEntry { id: NativeId::GetClockHours, name: "CLOCK::GET_CLOCK_HOURS", hash: 0x3D4E6E6637D30DF7, rva: 0x03CD_0E10 },
    NativeEntry { id: NativeId::GetClockMinutes, name: "CLOCK::GET_CLOCK_MINUTES", hash: 0x47DC2440B1E9DDCE, rva: 0x03CD_0E60 },
    NativeEntry { id: NativeId::GetClockSeconds, name: "CLOCK::GET_CLOCK_SECONDS", hash: 0x9D4A0F7F49EFE541, rva: 0x03CD_0F00 },
    NativeEntry { id: NativeId::GetPlayerWantedLevel, name: "PLAYER::GET_PLAYER_WANTED_LEVEL", hash: 0xF6740262543ACD06, rva: 0x03E8_85A0 },
    NativeEntry { id: NativeId::GetVehicleBodyHealth, name: "VEHICLE::GET_VEHICLE_BODY_HEALTH", hash: 0x81CC3E91BDEEC47A, rva: 0x04A8_6150 },
    NativeEntry { id: NativeId::GetVehicleEngineHealth, name: "VEHICLE::GET_VEHICLE_ENGINE_HEALTH", hash: 0xBC4DDF7E6F240053, rva: 0x04A8_65D0 },
    NativeEntry { id: NativeId::GetCurrentPedWeapon, name: "WEAPON::GET_CURRENT_PED_WEAPON", hash: 0x465FE2ABC5781BB4, rva: 0x04A8_2950 },
    NativeEntry { id: NativeId::GetBestPedWeapon, name: "WEAPON::GET_BEST_PED_WEAPON", hash: 0x7477751D7B7C1671, rva: 0x04A8_21A0 },
    NativeEntry { id: NativeId::SetEntityHealth, name: "ENTITY::SET_ENTITY_HEALTH", hash: 0x742054EA53D89812, rva: 0x03C1_3BE0 },
    NativeEntry { id: NativeId::ApplyDamageToPed, name: "PED::APPLY_DAMAGE_TO_PED", hash: 0x29C0E72B968EA831, rva: 0x04BD_88B0 },
    NativeEntry { id: NativeId::SetClockTime, name: "CLOCK::SET_CLOCK_TIME", hash: 0x04D21127C5AD3A60, rva: 0x03CD_69A0 },
    NativeEntry { id: NativeId::AdvanceClockTimeTo, name: "CLOCK::ADVANCE_CLOCK_TIME_TO", hash: 0x1772F4E2FE7B8AF5, rva: 0x03CC_D7E0 },
    NativeEntry { id: NativeId::SetCurrentPedWeapon, name: "WEAPON::SET_CURRENT_PED_WEAPON", hash: 0xAB6883F352096D4D, rva: 0x04A8_ECA0 },
    NativeEntry { id: NativeId::ClearPlayerWantedLevel, name: "PLAYER::CLEAR_PLAYER_WANTED_LEVEL", hash: 0x6D738559B1B46693, rva: 0x03E8_3400 },
    NativeEntry { id: NativeId::SetDisablePlayerWantedLevel, name: "PLAYER::_SET_DISABLE_PLAYER_WANTED_LEVEL", hash: 0xC6E004E4798B2EC7, rva: 0x03E9_1860 },
    NativeEntry { id: NativeId::SetMaxWantedLevel2, name: "PLAYER::_SET_MAX_WANTED_LEVEL_2", hash: 0xEA51341D15921F32, rva: 0x03E9_0BC0 },
    NativeEntry { id: NativeId::TaskJump, name: "TASK::TASK_JUMP", hash: 0xFB1F984EF51BF79E, rva: 0x044C_6EF0 },
    NativeEntry { id: NativeId::SetPedIntoVehicle, name: "PED::SET_PED_INTO_VEHICLE", hash: 0x61E3F9C208A4F29D, rva: 0x04BF_8EA0 },
    // Vehicle Spawn & Tuning (journal#64, journal#157)
    NativeEntry { id: NativeId::VehicleIsValidModelHash, name: "VEHICLE::_VEHICLE_IS_VALID_MODEL_HASH", hash: 0x34EC359184E16AE4, rva: 0x04A9_6E20 },
    NativeEntry { id: NativeId::IsThisModelACar, name: "VEHICLE::IS_THIS_MODEL_A_CAR", hash: 0x6241EB3F464A92E9, rva: 0x04A8_98A0 },
    NativeEntry { id: NativeId::IsThisModelABike, name: "VEHICLE::IS_THIS_MODEL_A_BIKE", hash: 0xDEDA33888CCE42E0, rva: 0x04A8_9780 },
    NativeEntry { id: NativeId::IsThisModelABicycle, name: "VEHICLE::IS_THIS_MODEL_A_BICYCLE", hash: 0xD7CA5AE9D45F5198, rva: 0x04A8_96C0 },
    NativeEntry { id: NativeId::IsThisModelAQuadbike, name: "VEHICLE::IS_THIS_MODEL_A_QUADBIKE", hash: 0xEAFCEB0E8164EABF, rva: 0x04A8_99C0 },
    NativeEntry { id: NativeId::IsThisModelABoat, name: "VEHICLE::IS_THIS_MODEL_A_BOAT", hash: 0xA48BC4EA86630383, rva: 0x04A8_97E0 },
    NativeEntry { id: NativeId::IsThisModelAHeli, name: "VEHICLE::IS_THIS_MODEL_A_HELI", hash: 0xB9874E62FB539C94, rva: 0x04A8_9900 },
    NativeEntry { id: NativeId::IsThisModelAPlane, name: "VEHICLE::IS_THIS_MODEL_A_PLANE", hash: 0x535078529427C5E3, rva: 0x04A8_9960 },
    NativeEntry { id: NativeId::IsThisModelABus, name: "VEHICLE::_IS_THIS_MODEL_A_BUS", hash: 0x53852E42645E00E9, rva: 0x04A8_9840 },
    NativeEntry { id: NativeId::CreateVehicleAsync, name: "VEHICLE::_CREATE_VEHICLE_FROM_SETUP_ASYNC", hash: 0xE964952958DEF7B3, rva: 0x04A8_0260 },
    NativeEntry { id: NativeId::DeleteVehicle, name: "VEHICLE::DELETE_VEHICLE", hash: 0x73B58F071DF56F62, rva: 0x04A8_0530 },
    NativeEntry { id: NativeId::SetVehicleModKit, name: "VEHICLE::SET_VEHICLE_MOD_KIT", hash: 0x3A33F4F946FA55EE, rva: 0x04A9_3DF0 },
    NativeEntry { id: NativeId::SetVehicleLivery, name: "VEHICLE::SET_VEHICLE_LIVERY", hash: 0xED60C59FF0F96510, rva: 0x04A8_C7D0 },
    NativeEntry { id: NativeId::SetVehicleOnGroundProperly, name: "VEHICLE::SET_VEHICLE_ON_GROUND_PROPERLY", hash: 0xFE1F80AD8D9CCCDA, rva: 0x04A9_4020 },
    // Weapon Collections & Attachments (journal#64, journal#158)
    NativeEntry { id: NativeId::GiveWeaponCollectionToPed, name: "WEAPON::_GIVE_WEAPON_COLLECTION_TO_PED", hash: 0x338DA2FB7665FB50, rva: 0x04A8_7EA0 },
    NativeEntry { id: NativeId::GiveWeaponToPedWithOptions, name: "WEAPON::_GIVE_WEAPON_TO_PED_WITH_OPTIONS", hash: 0xF6B90B9A3B4F8493, rva: 0x04A8_7F20 },
    NativeEntry { id: NativeId::CreateWeaponObjectAsync, name: "WEAPON::_CREATE_WEAPON_OBJECT_ASYNC", hash: 0x369B62E9F091CA37, rva: 0x04A8_03B0 },
    NativeEntry { id: NativeId::MakePedDropWeapon, name: "WEAPON::MAKE_PED_DROP_WEAPON", hash: 0x1AFD2C98310B39A2, rva: 0x04A8_BCE0 },
    NativeEntry { id: NativeId::CanWeaponGuidAcceptComponent, name: "WEAPON::_CAN_WEAPON_GUID_ACCEPT_COMPONENT", hash: 0xD7FA81D97726E299, rva: 0x04A7_F750 },
    NativeEntry { id: NativeId::AddWeaponObjectComponents, name: "WEAPON::_ADD_WEAPON_OBJECT_COMPONENTS", hash: 0x7EB4D8252084C7E1, rva: 0x04A7_E7C0 },
    // Interactive World Objects & Pickups (journal#159)
    NativeEntry { id: NativeId::CreateObject, name: "OBJECT::CREATE_OBJECT", hash: 0x62D7F2A8EC299D67, rva: 0x04C1_2A70 },
    NativeEntry { id: NativeId::CreatePickup, name: "OBJECT::CREATE_PICKUP", hash: 0xC22A05A7045F73AF, rva: 0x04C1_2CA0 },
    NativeEntry { id: NativeId::CreateKitObjectAsync, name: "OBJECT::_CREATE_KIT_OBJECT_ASYNC", hash: 0x38DF8677F06E106C, rva: 0x03E8_38F0 },
    // Apparel / Outfit Collections (journal#64)
    NativeEntry { id: NativeId::CopyPedOutfitToCollection, name: "MISC::_COPY_PED_OUTFIT_TO_COLLECTION", hash: 0xB50C7619AE6B8700, rva: 0x03E8_3710 },
    NativeEntry { id: NativeId::InsertOutfitCollectionItem, name: "MISC::_INSERT_OUTFIT_COLLECTION_ITEM", hash: 0x702229C7017811F7, rva: 0x03E8_2810 },
    NativeEntry { id: NativeId::RemoveConflictingOutfitCollectionItems, name: "MISC::_REMOVE_CONFLICTING_OUTFIT_COLLECTION_ITEMS", hash: 0x24B7F84B4D189D25, rva: 0x03E8_EF60 },
    NativeEntry { id: NativeId::ForceApplyOutfitFromCollectionToPed, name: "MISC::_FORCE_APPLY_OUTFIT_FROM_COLLECTION_TO_PED", hash: 0x445E49C55E96BD9E, rva: 0x03E8_4630 },
    NativeEntry { id: NativeId::ReleaseOutfitCollection, name: "MISC::_RELEASE_OUTFIT_COLLECTION", hash: 0x8D7FC24751107432, rva: 0x03E8_EE50 },
    // Catch-All Unknown Game Event Discovery Tap (journal#37, journal#64)
    NativeEntry { id: NativeId::GetNumberOfEvents, name: "SCRIPT::_GET_NUMBER_OF_EVENTS", hash: 0x4566E7F729CA9638, rva: 0x029C_C170 },
    NativeEntry { id: NativeId::GetEventData, name: "SCRIPT::GET_EVENT_DATA", hash: 0xB43C52820BB931FC, rva: 0x029C_C370 },
    NativeEntry { id: NativeId::GetEventExists, name: "SCRIPT::GET_EVENT_EXISTS", hash: 0x5071F60BB354A77E, rva: 0x03E8_8A30 },
    // Cash & Character State (journal#63, journal#64)
    NativeEntry { id: NativeId::GetPedMoney, name: "PED::GET_PED_MONEY", hash: 0x45784518C096EBA4, rva: 0x04BC_D440 },
    NativeEntry { id: NativeId::SetPedMoney, name: "PED::SET_PED_MONEY", hash: 0x797B3E4A563769F1, rva: 0x04BD_A140 },
    // Mission & Story Suppression (CON-4, journal#69)
    NativeEntry { id: NativeId::SetMissionFlag, name: "MISC::SET_MISSION_FLAG", hash: 0x37A6A63FE57FA549, rva: 0x03E9_0DF0 },
    NativeEntry { id: NativeId::RequestThreadExit, name: "SCRIPT::_REQUEST_THREAD_EXIT", hash: 0xA8529B93821B9BCE, rva: 0x0446_1290 },
    NativeEntry { id: NativeId::SetNoLoadingScreen, name: "SCRIPT::SET_NO_LOADING_SCREEN", hash: 0x55FC706AA347CEA9, rva: 0x0446_0930 },
    NativeEntry { id: NativeId::SetMissionHudListVisible, name: "HUD::_SET_MISSION_HUD_LIST_VISIBLE", hash: 0x17C0A88F751A05B8, rva: 0x044C_DB00 },
    NativeEntry { id: NativeId::SetMissionHudNotificationVisible, name: "HUD::_SET_MISSION_HUD_NOTIFICATION_VISIBLE", hash: 0x63DCA37ACEEB4F2E, rva: 0x044C_DBA0 },
    NativeEntry { id: NativeId::ReleaseMissionHud, name: "HUD::_RELEASE_MISSION_HUD", hash: 0x450048896ACC781D, rva: 0x044C_C2B0 },
    NativeEntry { id: NativeId::SetObjectiveBlipActive, name: "MAP::_SET_OBJECTIVE_BLIP_ACTIVE", hash: 0x08D576189DCC9F68, rva: 0x044C_3790 },
    NativeEntry { id: NativeId::SetBlipTypeEnabled, name: "MAP::_SET_BLIP_TYPE_ENABLED", hash: 0xF2E464A4CC623307, rva: 0x044C_2B70 },
    NativeEntry { id: NativeId::SetStoryCharacterTemperamentSuppressed, name: "PLAYER::_SET_STORY_CHARACTER_TEMPERAMENT_SUPPRESSED", hash: 0x7EC277E8679C958F, rva: 0x0450_8D00 },
    // Mobile Phone & SMS (journal#70)
    NativeEntry { id: NativeId::IsPedMobilePhoneActive, name: "MOBILE::_IS_PED_MOBILE_PHONE_ACTIVE", hash: 0x7030AF245D52AA90, rva: 0x04C1_8200 },
    NativeEntry { id: NativeId::CanPedUseMobilePhone, name: "MOBILE::_CAN_PED_USE_MOBILE_PHONE", hash: 0xC8FCA87ACD4A3FA2, rva: 0x04C1_2660 },
    NativeEntry { id: NativeId::GetMobilePhoneStateForPed, name: "MOBILE::_GET_MOBILE_PHONE_STATE_FOR_PED", hash: 0xA0567FFC02A30D36, rva: 0x04C1_35F0 },
    NativeEntry { id: NativeId::SetMobilePhoneStateForPed, name: "MOBILE::_SET_MOBILE_PHONE_STATE_FOR_PED", hash: 0xC0E4642E65478112, rva: 0x04C1_6E80 },
    NativeEntry { id: NativeId::GetPlayerMobilePhoneMode, name: "MOBILE::_GET_PLAYER_MOBILE_PHONE_MODE", hash: 0xEE08AEB317290C94, rva: 0x04C1_3B90 },
    NativeEntry { id: NativeId::SetPlayerMobilePhoneMode, name: "MOBILE::_SET_PLAYER_MOBILE_PHONE_MODE", hash: 0xFB2F78A04FC0C8EE, rva: 0x04C1_7990 },
    NativeEntry { id: NativeId::GetMobilePhoneModelForPed, name: "MOBILE::_GET_MOBILE_PHONE_MODEL_FOR_PED", hash: 0xC9C4698B309482AE, rva: 0x04C1_8300 },
    NativeEntry { id: NativeId::DestroyMobilePhoneForPed, name: "MOBILE::_DESTROY_MOBILE_PHONE_FOR_PED", hash: 0x90BBF18029130F9D, rva: 0x04C1_2E30 },
    NativeEntry { id: NativeId::GetTextMessageSlotCount, name: "MISC::_GET_TEXT_MESSAGE_SLOT_COUNT", hash: 0x1E39988B8EE0911D, rva: 0x03CD_3550 },
    // Model Validation & Streaming (journal#159, journal#160)
    NativeEntry { id: NativeId::IsModelValid, name: "STREAMING::IS_MODEL_VALID", hash: 0xF848F103C6D37271, rva: 0x0445_F9B0 },
    NativeEntry { id: NativeId::IsModelAPed, name: "STREAMING::IS_MODEL_A_PED", hash: 0x292E82253C0F6216, rva: 0x0446_04E0 },
    NativeEntry { id: NativeId::IsModelInCdimage, name: "STREAMING::IS_MODEL_IN_CDIMAGE", hash: 0x8E930071290C4928, rva: 0x0446_99E0 },
    // Character Stats & Protagonist / Inter-Character Relationships (journal#161)
    NativeEntry { id: NativeId::GetRelationshipValue, name: "PLAYER::_GET_RELATIONSHIP_VALUE", hash: 0x90E741FD01D39097, rva: 0x0450_18B0 },
    NativeEntry { id: NativeId::SetRelationshipValue, name: "PLAYER::_SET_RELATIONSHIP_VALUE", hash: 0xE511D254B392363D, rva: 0x0450_8950 },
    NativeEntry { id: NativeId::GetRelationshipState, name: "PLAYER::_GET_RELATIONSHIP_STATE", hash: 0x079CC8ACD422F8FD, rva: 0x0450_1810 },
    NativeEntry { id: NativeId::SetRelationshipState, name: "PLAYER::_SET_RELATIONSHIP_STATE", hash: 0x3F29BC097139E9E0, rva: 0x0450_8860 },
    NativeEntry { id: NativeId::GetRelationshipTier, name: "PLAYER::_GET_RELATIONSHIP_TIER", hash: 0x1042FF45EADB37E1, rva: 0x0450_1860 },
    NativeEntry { id: NativeId::SetPerscharRelationshipScore, name: "PERSCHAR::_SET_PERSCHAR_RELATIONSHIP_SCORE", hash: 0x33D253FD995F1CE2, rva: 0x0450_7090 },
    NativeEntry { id: NativeId::SetRelationshipBetweenGroups, name: "PED::SET_RELATIONSHIP_BETWEEN_GROUPS", hash: 0xC8A5C85240DA1476, rva: 0x04BD_B410 },
    NativeEntry { id: NativeId::SetStoryCharacterTemperamentValue, name: "PLAYER::_SET_STORY_CHARACTER_TEMPERAMENT_VALUE", hash: 0x4FA3A918D3A62600, rva: 0x0450_8D50 },
    NativeEntry { id: NativeId::GetStoryCharacterTemperamentValue, name: "PLAYER::_GET_STORY_CHARACTER_TEMPERAMENT_VALUE", hash: 0xDBC5FD94E329B1B7, rva: 0x0450_2060 },
    NativeEntry { id: NativeId::SetPedMaxHealth, name: "PED::SET_PED_MAX_HEALTH", hash: 0xB0CBE62C0A09C873, rva: 0x04BD_9830 },
    NativeEntry { id: NativeId::ForceSetPedArmourOnBodyPart, name: "PED::_FORCE_SET_PED_ARMOUR_ON_BODY_PART", hash: 0xD4074D363491668F, rva: 0x04BC_A200 },
    NativeEntry { id: NativeId::ChangePedStamina, name: "PED::CHANGE_PED_STAMINA", hash: 0x3F1794613C2B48AB, rva: 0x04BC_75B0 },
    NativeEntry { id: NativeId::StatIdSetInt, name: "STATS::STAT_ID_SET_INT", hash: 0x6A19A1115B220A20, rva: 0x0446_40B0 },
    NativeEntry { id: NativeId::StatIdGetInt, name: "STATS::STAT_ID_GET_INT", hash: 0x37FD10C1898043D5, rva: 0x0446_3DE0 },
    // Player Model / Skin Swap (SetPlayerModel declared above)
    NativeEntry { id: NativeId::ChangePlayerPed, name: "PLAYER::CHANGE_PLAYER_PED", hash: 0xF4F8302A9720DDC6, rva: 0x0445_C5A0 },
];

pub fn lookup_native_rva(id: NativeId) -> Option<u32> {
    SCARLETT_1_0_2_1_NATIVES
        .iter()
        .find(|e| e.id == id)
        .map(|e| e.rva)
}

/// Autonomous RAGE 9 direct-RVA native invoker bound to the mapped `game_scarlett_master.exe` base.
/// Must ONLY be called from the hooked `script_tick` thread (`RVA 0x03DE2550`).
pub struct DirectRvaNativeInvoker {
    image_base: usize,
}

impl DirectRvaNativeInvoker {
    pub fn new(image_base: usize) -> Self {
        Self { image_base }
    }

    pub fn resolve_handler(&self, id: NativeId) -> Option<NativeHandler> {
        let rva = lookup_native_rva(id)? as usize;
        let addr = self.image_base.checked_add(rva)?;
        Some(unsafe { std::mem::transmute::<usize, NativeHandler>(addr) })
    }
}

impl NativeInvoker for DirectRvaNativeInvoker {
    fn invoke(&self, id: NativeId, ctx: &mut NativeContext) -> bool {
        let Some(handler) = self.resolve_handler(id) else {
            return false;
        };
        ctx.bind_self();
        unsafe {
            handler(&mut ctx.raw as *mut Gta6NativeCallCtx);
        }
        true
    }
}
