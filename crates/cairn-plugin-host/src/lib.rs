//! Out-of-process Sidecar plugin host (`JSON-RPC 2.0` + `Arrow IPC` over stdio) for `cairn`.

pub mod host;
pub mod manifest;
pub mod protocol;

pub use host::SidecarDriver;
pub use manifest::{compute_file_sha256, verify_plugin_manifest, PluginManifest};
pub use protocol::{
    decode_arrow_frame_payload, encode_arrow_frame_payload, read_frame, write_frame, FrameType,
    JsonRpcErrorObj, JsonRpcRequest, JsonRpcResponse, SidecarFrame, FRAME_MAGIC,
};
