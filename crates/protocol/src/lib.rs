//! Big Star Editor `protocol` layer: every message between the host and a frontend, and how they travel.
//! Pure: no filesystem, no sockets, safe for the browser.
//!
//! A connection opens with a `Hello` carrying the protocol version and the access token, answered by a `Welcome` or a
//! `Refused`. After that the frontend sends `Request`s with ids of its own choosing, the host answers each with one
//! `Response` carrying the same id, and sends `Event`s whenever something happens that nobody asked about.

mod graphics;
mod message;
mod service;
mod wire;

pub use graphics::{
    ATLAS_COLUMNS, ActorCatalog, ActorDraw, ActorInfo, ActorInput, DrawCommand, DrawKind, ImageGraphics, LayerFrame, LevelGraphics, LiquidSurface,
    ProjectSettings, SurfaceWave, TextureData, TextureId, TilesetGraphics,
};
pub use message::{
    AreaSummary, BuildConfigKind, BuildDiagnostic, BuildEvent, BuildOutcome, ClientFrame, DiagnosticLevel, DirectoryEntry, DirectoryEntryKind,
    DirectoryListing, EditOutcome, EntryKey, Event, FileEntry, FileIcon, FileStatus, FileWrite, FilesystemListing, FoundEntity, GraphicsSubject,
    LayerListEntry, LayerListing, LevelBytes, LevelEdit, LevelGroup, LevelId, LevelListing, LevelSnapshot, LevelSounds, LevelSummary, LogLevel,
    Map16Overlay, ModuleChoice, ObjectBankOverlays, PROTOCOL_VERSION, ProjectData, ProjectInfo, ProjectMode, ProjectSummary, ROM_CHUNK_BYTES,
    RecoverableLevel, Request, RequestId, ResourceBytes, Response, ResponseResult, ServerFrame, SimulatedActor, SimulationFrame, SimulationState,
    TilemapSlot, TilesetResources, TilesetSlot, sim_keys,
};
pub use service::Service;
pub use wire::{decode_client_frame, decode_server_frame, encode_client_frame, encode_server_frame};

#[cfg(test)]
mod tests;
