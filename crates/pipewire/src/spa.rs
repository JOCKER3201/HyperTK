// Ported from PipeWire 1.6.12 (MIT):
//   spa/include/spa/utils/type.h, spa/include/spa/utils/defs.h,
//   spa/include/spa/pod/pod.h, spa/include/spa/param/param.h,
//   spa/include/spa/param/props.h, spa/include/spa/param/route.h,
//   spa/include/spa/param/audio/raw.h
// See LICENSES/MIT-pipewire.txt.
//
// PORT: only the constants the protocol and the audio
// PORT: model use; names keep the upstream suffixes in upper snake case.
//
// Owner: pipewire-protocol.

//! SPA's constants (values from the headers named above; they are ABI).

/// `SPA_TYPE_*` (`utils/type.h`).
pub mod types {
    /// `SPA_TYPE_None`.
    pub const NONE: u32 = 1;
    /// `SPA_TYPE_Bool`.
    pub const BOOL: u32 = 2;
    /// `SPA_TYPE_Id`.
    pub const ID: u32 = 3;
    /// `SPA_TYPE_Int`.
    pub const INT: u32 = 4;
    /// `SPA_TYPE_Long`.
    pub const LONG: u32 = 5;
    /// `SPA_TYPE_Float`.
    pub const FLOAT: u32 = 6;
    /// `SPA_TYPE_Double`.
    pub const DOUBLE: u32 = 7;
    /// `SPA_TYPE_String`.
    pub const STRING: u32 = 8;
    /// `SPA_TYPE_Bytes`.
    pub const BYTES: u32 = 9;
    /// `SPA_TYPE_Rectangle`.
    pub const RECTANGLE: u32 = 10;
    /// `SPA_TYPE_Fraction`.
    pub const FRACTION: u32 = 11;
    /// `SPA_TYPE_Bitmap`.
    pub const BITMAP: u32 = 12;
    /// `SPA_TYPE_Array`.
    pub const ARRAY: u32 = 13;
    /// `SPA_TYPE_Struct`.
    pub const STRUCT: u32 = 14;
    /// `SPA_TYPE_Object`.
    pub const OBJECT: u32 = 15;
    /// `SPA_TYPE_Sequence`.
    pub const SEQUENCE: u32 = 16;
    /// `SPA_TYPE_Pointer`.
    pub const POINTER: u32 = 17;
    /// `SPA_TYPE_Fd`.
    pub const FD: u32 = 18;
    /// `SPA_TYPE_Choice`.
    pub const CHOICE: u32 = 19;
    /// `SPA_TYPE_Pod`.
    pub const POD: u32 = 20;

    /// `SPA_TYPE_OBJECT_PropInfo`.
    pub const OBJECT_PROP_INFO: u32 = 0x40001;
    /// `SPA_TYPE_OBJECT_Props`.
    pub const OBJECT_PROPS: u32 = 0x40002;
    /// `SPA_TYPE_OBJECT_Format`.
    pub const OBJECT_FORMAT: u32 = 0x40003;
    /// `SPA_TYPE_OBJECT_ParamProfile`.
    pub const OBJECT_PARAM_PROFILE: u32 = 0x40007;
    /// `SPA_TYPE_OBJECT_ParamRoute`.
    pub const OBJECT_PARAM_ROUTE: u32 = 0x40009;
}

/// `enum spa_param_type` (`param/param.h`).
pub mod param {
    /// `SPA_PARAM_Invalid`.
    pub const INVALID: u32 = 0;
    /// `SPA_PARAM_PropInfo`.
    pub const PROP_INFO: u32 = 1;
    /// `SPA_PARAM_Props`.
    pub const PROPS: u32 = 2;
    /// `SPA_PARAM_EnumFormat`.
    pub const ENUM_FORMAT: u32 = 3;
    /// `SPA_PARAM_Format`.
    pub const FORMAT: u32 = 4;
    /// `SPA_PARAM_Buffers`.
    pub const BUFFERS: u32 = 5;
    /// `SPA_PARAM_Meta`.
    pub const META: u32 = 6;
    /// `SPA_PARAM_IO`.
    pub const IO: u32 = 7;
    /// `SPA_PARAM_EnumProfile`.
    pub const ENUM_PROFILE: u32 = 8;
    /// `SPA_PARAM_Profile`.
    pub const PROFILE: u32 = 9;
    /// `SPA_PARAM_EnumPortConfig`.
    pub const ENUM_PORT_CONFIG: u32 = 10;
    /// `SPA_PARAM_PortConfig`.
    pub const PORT_CONFIG: u32 = 11;
    /// `SPA_PARAM_EnumRoute`.
    pub const ENUM_ROUTE: u32 = 12;
    /// `SPA_PARAM_Route`.
    pub const ROUTE: u32 = 13;

    /// `SPA_PARAM_INFO_SERIAL`: toggled to signal a change.
    pub const INFO_SERIAL: u32 = 1 << 0;
    /// `SPA_PARAM_INFO_READ`.
    pub const INFO_READ: u32 = 1 << 1;
    /// `SPA_PARAM_INFO_WRITE`.
    pub const INFO_WRITE: u32 = 1 << 2;
}

/// `enum spa_prop` (`param/props.h`): the keys of `Props` objects.
pub mod prop {
    /// `SPA_PROP_volume`: a volume (Float): 0.0 silence, 1.0 no attenuation.
    pub const VOLUME: u32 = 0x10003;
    /// `SPA_PROP_mute`: mute (Bool).
    pub const MUTE: u32 = 0x10004;
    /// `SPA_PROP_channelVolumes`: a volume array, one (linear) volume per channel (Array of Float).
    pub const CHANNEL_VOLUMES: u32 = 0x10008;
    /// `SPA_PROP_volumeBase`: a volume base (Float).
    pub const VOLUME_BASE: u32 = 0x10009;
    /// `SPA_PROP_volumeStep`: a volume step (Float).
    pub const VOLUME_STEP: u32 = 0x1000a;
    /// `SPA_PROP_channelMap`: a channel map array (Array of Id enum spa_audio_channel).
    pub const CHANNEL_MAP: u32 = 0x1000b;
    /// `SPA_PROP_monitorMute`: mute (Bool) of the monitor.
    pub const MONITOR_MUTE: u32 = 0x1000c;
    /// `SPA_PROP_monitorVolumes`: a volume array of the monitor (Array of Float).
    pub const MONITOR_VOLUMES: u32 = 0x1000d;
    /// `SPA_PROP_softMute`: mute (Bool) applied in software.
    pub const SOFT_MUTE: u32 = 0x1000f;
    /// `SPA_PROP_softVolumes`: a volume array applied in software (Array of Float).
    pub const SOFT_VOLUMES: u32 = 0x10010;
}

/// `enum spa_param_route` (`param/route.h`): the keys of `Route` objects.
pub mod route {
    /// `SPA_PARAM_ROUTE_index`: the index of the routing destination (Int).
    pub const INDEX: u32 = 1;
    /// `SPA_PARAM_ROUTE_direction`: input or output (Id enum spa_direction).
    pub const DIRECTION: u32 = 2;
    /// `SPA_PARAM_ROUTE_device`: the device id (Int).
    pub const DEVICE: u32 = 3;
    /// `SPA_PARAM_ROUTE_name`: the name of the routing destination (String).
    pub const NAME: u32 = 4;
    /// `SPA_PARAM_ROUTE_description`: the description of the destination (String).
    pub const DESCRIPTION: u32 = 5;
    /// `SPA_PARAM_ROUTE_priority`: the priority of the destination (Int).
    pub const PRIORITY: u32 = 6;
    /// `SPA_PARAM_ROUTE_available`: the availability of the destination (Id enum spa_param_availability).
    pub const AVAILABLE: u32 = 7;
    /// `SPA_PARAM_ROUTE_info`: an info struct (Struct of the number of pairs and String key, String value pairs).
    pub const INFO: u32 = 8;
    /// `SPA_PARAM_ROUTE_profiles`: the associated profile indexes (Array of Int).
    pub const PROFILES: u32 = 9;
    /// `SPA_PARAM_ROUTE_props`: the properties (an object of type SPA_TYPE_OBJECT_Props).
    pub const PROPS: u32 = 10;
    /// `SPA_PARAM_ROUTE_devices`: the associated device indexes (Array of Int).
    pub const DEVICES: u32 = 11;
    /// `SPA_PARAM_ROUTE_profile`: the profile id (Int).
    pub const PROFILE: u32 = 12;
    /// `SPA_PARAM_ROUTE_save`: whether the route should be saved (Bool).
    pub const SAVE: u32 = 13;
}

/// `enum spa_choice_type` (`pod/pod.h`).
pub mod choice {
    /// `SPA_CHOICE_None`.
    pub const NONE: u32 = 0;
    /// `SPA_CHOICE_Range`.
    pub const RANGE: u32 = 1;
    /// `SPA_CHOICE_Step`.
    pub const STEP: u32 = 2;
    /// `SPA_CHOICE_Enum`.
    pub const ENUM: u32 = 3;
    /// `SPA_CHOICE_Flags`.
    pub const FLAGS: u32 = 4;
}

/// `enum spa_direction` (`utils/defs.h`).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Direction {
    /// 0
    Input,
    /// 1
    Output,
}

impl Direction {
    /// From the wire value (anything but 1 is `Input`).
    pub fn from_u32(value: u32) -> Direction {
        if value == 1 {
            Direction::Output
        } else {
            Direction::Input
        }
    }
}

/// `enum spa_audio_channel` (`param/audio/raw.h`), the positions the shell
/// meets; other values are kept raw.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum AudioChannel {
    /// 0
    Unknown,
    /// 1
    Na,
    /// 2
    Mono,
    /// 3
    FrontLeft,
    /// 4
    FrontRight,
    /// 5
    FrontCenter,
    /// 6
    LowFrequency,
    /// 7
    SideLeft,
    /// 8
    SideRight,
    /// 9
    FrontLeftCenter,
    /// 10
    FrontRightCenter,
    /// 11
    RearCenter,
    /// 12
    RearLeft,
    /// 13
    RearRight,
    /// Any other value (top channels, aux channels, ...).
    Other(u32),
}

impl AudioChannel {
    /// From the wire value.
    pub fn from_u32(value: u32) -> AudioChannel {
        match value {
            0 => AudioChannel::Unknown,
            1 => AudioChannel::Na,
            2 => AudioChannel::Mono,
            3 => AudioChannel::FrontLeft,
            4 => AudioChannel::FrontRight,
            5 => AudioChannel::FrontCenter,
            6 => AudioChannel::LowFrequency,
            7 => AudioChannel::SideLeft,
            8 => AudioChannel::SideRight,
            9 => AudioChannel::FrontLeftCenter,
            10 => AudioChannel::FrontRightCenter,
            11 => AudioChannel::RearCenter,
            12 => AudioChannel::RearLeft,
            13 => AudioChannel::RearRight,
            other => AudioChannel::Other(other),
        }
    }

    /// The wire value.
    pub fn to_u32(self) -> u32 {
        match self {
            AudioChannel::Unknown => 0,
            AudioChannel::Na => 1,
            AudioChannel::Mono => 2,
            AudioChannel::FrontLeft => 3,
            AudioChannel::FrontRight => 4,
            AudioChannel::FrontCenter => 5,
            AudioChannel::LowFrequency => 6,
            AudioChannel::SideLeft => 7,
            AudioChannel::SideRight => 8,
            AudioChannel::FrontLeftCenter => 9,
            AudioChannel::FrontRightCenter => 10,
            AudioChannel::RearCenter => 11,
            AudioChannel::RearLeft => 12,
            AudioChannel::RearRight => 13,
            AudioChannel::Other(value) => value,
        }
    }
}

/// The interface type names (`PW_TYPE_INTERFACE_*`:
/// `"PipeWire:Interface:<Name>"`).
pub mod interface {
    /// `PW_TYPE_INTERFACE_Core`.
    pub const CORE: &str = "PipeWire:Interface:Core";
    /// `PW_TYPE_INTERFACE_Registry`.
    pub const REGISTRY: &str = "PipeWire:Interface:Registry";
    /// `PW_TYPE_INTERFACE_Client`.
    pub const CLIENT: &str = "PipeWire:Interface:Client";
    /// `PW_TYPE_INTERFACE_Node`.
    pub const NODE: &str = "PipeWire:Interface:Node";
    /// `PW_TYPE_INTERFACE_Device`.
    pub const DEVICE: &str = "PipeWire:Interface:Device";
    /// `PW_TYPE_INTERFACE_Port`.
    pub const PORT: &str = "PipeWire:Interface:Port";
    /// `PW_TYPE_INTERFACE_Link`.
    pub const LINK: &str = "PipeWire:Interface:Link";
    /// `PW_TYPE_INTERFACE_Factory`.
    pub const FACTORY: &str = "PipeWire:Interface:Factory";
    /// `PW_TYPE_INTERFACE_Module`.
    pub const MODULE: &str = "PipeWire:Interface:Module";
    /// `PW_TYPE_INTERFACE_Metadata`.
    pub const METADATA: &str = "PipeWire:Interface:Metadata";
    /// `PW_TYPE_INTERFACE_Profiler`.
    pub const PROFILER: &str = "PipeWire:Interface:Profiler";

    /// `PW_VERSION_CORE`.
    pub const CORE_VERSION: u32 = 4;
    /// `PW_VERSION_REGISTRY`.
    pub const REGISTRY_VERSION: u32 = 3;
    /// `PW_VERSION_CLIENT`.
    pub const CLIENT_VERSION: u32 = 3;
    /// `PW_VERSION_NODE`.
    pub const NODE_VERSION: u32 = 3;
    /// `PW_VERSION_DEVICE`.
    pub const DEVICE_VERSION: u32 = 3;
    /// `PW_VERSION_PORT`.
    pub const PORT_VERSION: u32 = 3;
    /// `PW_VERSION_LINK`.
    pub const LINK_VERSION: u32 = 3;
    /// `PW_VERSION_METADATA`.
    pub const METADATA_VERSION: u32 = 3;
}
