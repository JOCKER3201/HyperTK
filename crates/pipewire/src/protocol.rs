// Ported from PipeWire 1.6.12 (MIT):
//   src/modules/module-protocol-native/protocol-native.c
//   src/modules/module-protocol-native/protocol-footer.c
//   src/modules/module-metadata/protocol-native.c
// See LICENSES/MIT-pipewire.txt.
//
// PORT: the marshalling of the methods this client sends and the
// PORT: demarshalling of the events it receives, as functions over
// PORT: PodBuilder/PodParser; no client-side resource objects.
// PORT: enum_params sends the caller's seq instead of the message's
// PORT: SPA_RESULT_RETURN_ASYNC(seq), so the caller can match the replies.
// PORT: demarshalled infos carry the change mask beside the public info
// PORT: types; merging is the proxies' (introspect.c).
//
// Owner: pipewire-protocol. Private: `remote` and `proxy` call it.

//! The marshalling of the native protocol (private).
//!
//! Every message body is one `Struct` POD of the arguments in the order of
//! `protocol-native.c`'s `*_marshal_*` / `*_demarshal_*` functions; a dict
//! is `Int n` and `n` pairs of `String`; a NULL string is a `None` POD; an
//! fd is an `Fd` POD (index); a param is the POD itself (or `None`).
//! Opcodes are the upstream `PW_*_METHOD_*` / `PW_*_EVENT_*` values
//! (method `ADD_LISTENER` 0 is local and never sent, so a proxy's first
//! wire method is opcode 1).

use crate::pod::{Pod, PodBuilder, PodError, PodParser};
use crate::properties::Properties;
use crate::proxy::{
    ClientInfo, DeviceInfo, LinkInfo, LinkState, MetadataProperty, NodeInfo, NodeState, ParamInfo,
    PortInfo,
};
use crate::remote::CoreInfo;
use crate::spa::Direction;

/// `MAX_DICT` (`connection.h`).
const MAX_DICT: i32 = 1024;
/// `MAX_PARAM_INFO` (`connection.h`).
const MAX_PARAM_INFO: i32 = 128;
/// `MAX_PERMISSIONS` (`connection.h`).
const MAX_PERMISSIONS: i32 = 4096;

/// `PW_ID_CORE`.
pub(crate) const ID_CORE: u32 = 0;
/// `PW_ID_CLIENT`.
pub(crate) const ID_CLIENT: u32 = 1;

/// `PW_CORE_METHOD_*` (`core.h`).
pub(crate) mod core_method {
    pub const HELLO: u8 = 1;
    pub const SYNC: u8 = 2;
    pub const PONG: u8 = 3;
    pub const GET_REGISTRY: u8 = 5;
    pub const DESTROY: u8 = 7;
}

/// `PW_CORE_EVENT_*` (`core.h`).
pub(crate) mod core_event {
    pub const INFO: u8 = 0;
    pub const DONE: u8 = 1;
    pub const PING: u8 = 2;
    pub const ERROR: u8 = 3;
    pub const REMOVE_ID: u8 = 4;
    pub const BOUND_ID: u8 = 5;
    pub const ADD_MEM: u8 = 6;
    pub const REMOVE_MEM: u8 = 7;
    pub const BOUND_PROPS: u8 = 8;
}

/// `PW_CLIENT_METHOD_UPDATE_PROPERTIES` (`client.h`).
pub(crate) const CLIENT_METHOD_UPDATE_PROPERTIES: u8 = 2;
/// `PW_CLIENT_EVENT_*` (`client.h`).
pub(crate) const CLIENT_EVENT_INFO: u8 = 0;
pub(crate) const CLIENT_EVENT_PERMISSIONS: u8 = 1;

/// `PW_REGISTRY_METHOD_BIND` (`core.h`).
pub(crate) const REGISTRY_METHOD_BIND: u8 = 1;
/// `PW_REGISTRY_EVENT_*` (`core.h`).
pub(crate) const REGISTRY_EVENT_GLOBAL: u8 = 0;
pub(crate) const REGISTRY_EVENT_GLOBAL_REMOVE: u8 = 1;

/// `PW_{NODE,DEVICE,PORT}_METHOD_*` (`node.h`, `device.h`, `port.h`: the
/// same numbers for the three).
pub(crate) const METHOD_SUBSCRIBE_PARAMS: u8 = 1;
pub(crate) const METHOD_ENUM_PARAMS: u8 = 2;
/// Node and device only.
pub(crate) const METHOD_SET_PARAM: u8 = 3;
/// `PW_{NODE,DEVICE,PORT,LINK}_EVENT_INFO`.
pub(crate) const EVENT_INFO: u8 = 0;
/// `PW_{NODE,DEVICE,PORT}_EVENT_PARAM`.
pub(crate) const EVENT_PARAM: u8 = 1;

/// `PW_METADATA_METHOD_*`, `PW_METADATA_EVENT_PROPERTY`
/// (`extensions/metadata.h`).
pub(crate) const METADATA_METHOD_SET_PROPERTY: u8 = 1;
pub(crate) const METADATA_METHOD_CLEAR: u8 = 2;
pub(crate) const METADATA_EVENT_PROPERTY: u8 = 0;

/// `FOOTER_CORE_OPCODE_GENERATION`, `FOOTER_CLIENT_OPCODE_GENERATION`.
pub(crate) const FOOTER_OPCODE_GENERATION: u32 = 0;

/// `PW_*_CHANGE_MASK_PROPS` of the core and the client.
pub(crate) const CORE_CHANGE_MASK_PROPS: u64 = 1 << 0;
pub(crate) const CLIENT_CHANGE_MASK_PROPS: u64 = 1 << 0;
/// `PW_NODE_CHANGE_MASK_*`.
pub(crate) const NODE_CHANGE_MASK_INPUT_PORTS: u64 = 1 << 0;
pub(crate) const NODE_CHANGE_MASK_OUTPUT_PORTS: u64 = 1 << 1;
pub(crate) const NODE_CHANGE_MASK_STATE: u64 = 1 << 2;
pub(crate) const NODE_CHANGE_MASK_PROPS: u64 = 1 << 3;
pub(crate) const NODE_CHANGE_MASK_PARAMS: u64 = 1 << 4;
/// `PW_{DEVICE,PORT}_CHANGE_MASK_*`.
pub(crate) const DEVICE_CHANGE_MASK_PROPS: u64 = 1 << 0;
pub(crate) const DEVICE_CHANGE_MASK_PARAMS: u64 = 1 << 1;
/// `PW_LINK_CHANGE_MASK_*`.
pub(crate) const LINK_CHANGE_MASK_STATE: u64 = 1 << 0;
pub(crate) const LINK_CHANGE_MASK_FORMAT: u64 = 1 << 1;
pub(crate) const LINK_CHANGE_MASK_PROPS: u64 = 1 << 2;

// ---------------------------------------------------------------------
// Building blocks

/// `push_dict`: a nested struct of `Int n` and the pairs.
fn push_dict(builder: &mut PodBuilder, dict: &Properties) {
    let frame = builder.push_struct();
    builder.int(i32::try_from(dict.len()).unwrap_or(i32::MAX));
    for (key, value) in dict.iter() {
        builder.string(Some(key));
        // push_item: values that look like pointers are not sent.
        builder.string(Some(if value.starts_with("pointer:") {
            ""
        } else {
            value
        }));
    }
    builder.pop(frame);
}

/// `parse_dict_struct`.
fn parse_dict(parser: &mut PodParser<'_>) -> Result<Properties, PodError> {
    let mut dict = parser.push_struct()?;
    let count = dict.int()?;
    if !(0..=MAX_DICT).contains(&count) {
        return Err(PodError::Invalid(format!("dict of {count} items")));
    }
    let mut properties = Properties::new();
    for _ in 0..count {
        let key = dict.string()?.unwrap_or_default();
        let value = dict.string()?.unwrap_or_default();
        // parse_item
        let value = if value.starts_with("pointer:") {
            String::new()
        } else {
            value
        };
        properties.insert(key, value);
    }
    Ok(properties)
}

/// `parse_params_struct`.
fn parse_params(parser: &mut PodParser<'_>) -> Result<Vec<ParamInfo>, PodError> {
    let mut params = parser.push_struct()?;
    let count = params.int()?;
    if !(0..=MAX_PARAM_INFO).contains(&count) {
        return Err(PodError::Invalid(format!("{count} param infos")));
    }
    let mut list = Vec::with_capacity(count as usize);
    for _ in 0..count {
        let id = params.id()?;
        let flags = params.int()? as u32;
        list.push(ParamInfo { id, flags });
    }
    Ok(list)
}

/// The arguments' struct of a message body.
fn arguments(body: &[u8]) -> Result<PodParser<'_>, PodError> {
    PodParser::new(body).push_struct()
}

/// A message body of one struct built by `build`.
fn message(build: impl FnOnce(&mut PodBuilder)) -> Vec<u8> {
    let mut builder = PodBuilder::new();
    let frame = builder.push_struct();
    build(&mut builder);
    builder.pop(frame);
    builder.finish()
}

/// `marshal_core_footers`: appends the client generation footer.
pub(crate) fn append_generation_footer(body: &mut Vec<u8>, generation: u64) {
    let mut builder = PodBuilder::new();
    let outer = builder.push_struct();
    builder.id(FOOTER_OPCODE_GENERATION);
    let inner = builder.push_struct();
    builder.long(generation as i64);
    builder.pop(inner);
    builder.pop(outer);
    body.extend_from_slice(&builder.finish());
}

/// `pre_demarshal` with `footer_core_demarshal`: the registry generation
/// of the footer after the arguments, when there is one. Malformed or
/// unknown footers are ignored, as upstream does.
pub(crate) fn footer_generation(body: &[u8]) -> Option<u64> {
    let mut parser = PodParser::new(body);
    parser.skip().ok()?;
    if parser.at_end() {
        return None;
    }
    let mut footer = parser.push_struct().ok()?;
    let mut generation = None;
    while let Ok(opcode) = footer.id() {
        let Ok(mut args) = footer.push_struct() else {
            break;
        };
        if opcode == FOOTER_OPCODE_GENERATION
            && let Ok(value) = args.long()
        {
            generation = Some(generation.unwrap_or(0).max(value as u64));
        }
    }
    generation
}

// ---------------------------------------------------------------------
// Methods (client to daemon)

/// `core_method_marshal_hello`.
pub(crate) fn core_hello(version: u32) -> Vec<u8> {
    message(|b| b.int(version as i32))
}

/// `core_method_marshal_sync`: `seq` is already
/// `SPA_RESULT_RETURN_ASYNC(message seq)`.
pub(crate) fn core_sync(id: u32, seq: i32) -> Vec<u8> {
    message(|b| {
        b.int(id as i32);
        b.int(seq);
    })
}

/// `core_method_marshal_pong`.
pub(crate) fn core_pong(id: u32, seq: i32) -> Vec<u8> {
    message(|b| {
        b.int(id as i32);
        b.int(seq);
    })
}

/// `core_method_marshal_get_registry`.
pub(crate) fn core_get_registry(version: u32, new_id: u32) -> Vec<u8> {
    message(|b| {
        b.int(version as i32);
        b.int(new_id as i32);
    })
}

/// `core_method_marshal_destroy`.
pub(crate) fn core_destroy(id: u32) -> Vec<u8> {
    message(|b| b.int(id as i32))
}

/// `client_marshal_update_properties`.
pub(crate) fn client_update_properties(properties: &Properties) -> Vec<u8> {
    message(|b| push_dict(b, properties))
}

/// `registry_marshal_bind`.
pub(crate) fn registry_bind(id: u32, type_name: &str, version: u32, new_id: u32) -> Vec<u8> {
    message(|b| {
        b.int(id as i32);
        b.string(Some(type_name));
        b.int(version as i32);
        b.int(new_id as i32);
    })
}

/// `{node,device,port}_marshal_subscribe_params`.
pub(crate) fn subscribe_params(ids: &[u32]) -> Vec<u8> {
    message(|b| b.pod(&Pod::id_array(ids)))
}

/// `{node,device,port}_marshal_enum_params`.
pub(crate) fn enum_params(
    seq: i32,
    id: u32,
    index: u32,
    num: u32,
    filter: Option<&Pod>,
) -> Vec<u8> {
    message(|b| {
        b.int(seq);
        b.id(id);
        b.int(index as i32);
        b.int(num as i32);
        match filter {
            Some(filter) => b.pod(filter),
            None => b.none(),
        }
    })
}

/// `{node,device}_marshal_set_param`.
pub(crate) fn set_param(id: u32, flags: u32, param: &Pod) -> Vec<u8> {
    message(|b| {
        b.id(id);
        b.int(flags as i32);
        b.pod(param);
    })
}

/// `metadata_marshal_set_property`.
pub(crate) fn metadata_set_property(
    subject: u32,
    key: &str,
    value_type: Option<&str>,
    value: Option<&str>,
) -> Vec<u8> {
    message(|b| {
        b.int(subject as i32);
        b.string(Some(key));
        b.string(value_type);
        b.string(value);
    })
}

/// `metadata_marshal_clear`.
pub(crate) fn metadata_clear() -> Vec<u8> {
    message(|b| b.none())
}

// ---------------------------------------------------------------------
// Events (daemon to client)

/// A core event.
#[derive(Debug)]
pub(crate) enum CoreEventMessage {
    Info {
        change_mask: u64,
        info: CoreInfo,
    },
    Done {
        id: u32,
        seq: i32,
    },
    Ping {
        id: u32,
        seq: i32,
    },
    Error {
        id: u32,
        seq: i32,
        res: i32,
        message: String,
    },
    RemoveId(u32),
    BoundId {
        id: u32,
        global_id: u32,
    },
    AddMem,
    RemoveMem,
    BoundProps {
        id: u32,
        global_id: u32,
    },
}

/// `core_event_demarshal_*` by opcode; `None` for unknown opcodes.
pub(crate) fn core_event(opcode: u8, body: &[u8]) -> Result<Option<CoreEventMessage>, PodError> {
    let mut p = arguments(body)?;
    let event = match opcode {
        core_event::INFO => {
            let id = p.int()? as u32;
            let cookie = p.int()? as u32;
            let user_name = p.string()?.unwrap_or_default();
            let host_name = p.string()?.unwrap_or_default();
            let version = p.string()?.unwrap_or_default();
            let name = p.string()?.unwrap_or_default();
            let change_mask = p.long()? as u64;
            let props = parse_dict(&mut p)?;
            CoreEventMessage::Info {
                change_mask,
                info: CoreInfo {
                    id,
                    cookie,
                    user_name,
                    host_name,
                    version,
                    name,
                    props,
                },
            }
        }
        core_event::DONE => CoreEventMessage::Done {
            id: p.int()? as u32,
            seq: p.int()?,
        },
        core_event::PING => CoreEventMessage::Ping {
            id: p.int()? as u32,
            seq: p.int()?,
        },
        core_event::ERROR => CoreEventMessage::Error {
            id: p.int()? as u32,
            seq: p.int()?,
            res: p.int()?,
            message: p.string()?.unwrap_or_default(),
        },
        core_event::REMOVE_ID => CoreEventMessage::RemoveId(p.int()? as u32),
        core_event::BOUND_ID => CoreEventMessage::BoundId {
            id: p.int()? as u32,
            global_id: p.int()? as u32,
        },
        core_event::ADD_MEM => {
            p.int()?;
            p.id()?;
            p.fd()?;
            p.int()?;
            CoreEventMessage::AddMem
        }
        core_event::REMOVE_MEM => {
            p.int()?;
            CoreEventMessage::RemoveMem
        }
        core_event::BOUND_PROPS => {
            let id = p.int()? as u32;
            let global_id = p.int()? as u32;
            parse_dict(&mut p)?;
            CoreEventMessage::BoundProps { id, global_id }
        }
        _ => return Ok(None),
    };
    Ok(Some(event))
}

/// `registry_demarshal_global`: `(id, permissions, type, version, props)`.
pub(crate) fn registry_global(
    body: &[u8],
) -> Result<(u32, u32, String, u32, Properties), PodError> {
    let mut p = arguments(body)?;
    let id = p.int()? as u32;
    let permissions = p.int()? as u32;
    let type_name = p.string()?.unwrap_or_default();
    let version = p.int()? as u32;
    let props = parse_dict(&mut p)?;
    Ok((id, permissions, type_name, version, props))
}

/// `registry_demarshal_global_remove`.
pub(crate) fn registry_global_remove(body: &[u8]) -> Result<u32, PodError> {
    Ok(arguments(body)?.int()? as u32)
}

/// `{node,device,port}_demarshal_param`: `(seq, id, index, next, param)`.
pub(crate) fn param_event(body: &[u8]) -> Result<(i32, u32, u32, u32, Pod), PodError> {
    let mut p = arguments(body)?;
    let seq = p.int()?;
    let id = p.id()?;
    let index = p.int()? as u32;
    let next = p.int()? as u32;
    let param = p.pod()?;
    Ok((seq, id, index, next, param))
}

/// `enum pw_node_state` from its wire value.
fn node_state(value: u32) -> NodeState {
    match value as i32 {
        0 => NodeState::Creating,
        1 => NodeState::Suspended,
        2 => NodeState::Idle,
        3 => NodeState::Running,
        _ => NodeState::Error,
    }
}

/// `enum pw_link_state` from its wire value.
fn link_state(value: i32) -> LinkState {
    match value {
        -1 => LinkState::Unlinked,
        0 => LinkState::Init,
        1 => LinkState::Negotiating,
        2 => LinkState::Allocating,
        3 => LinkState::Paused,
        4 => LinkState::Active,
        _ => LinkState::Error,
    }
}

/// `node_demarshal_info`: the change mask and the event's fields.
pub(crate) fn node_info(body: &[u8]) -> Result<(u64, NodeInfo), PodError> {
    let mut p = arguments(body)?;
    let id = p.int()? as u32;
    let max_input_ports = p.int()? as u32;
    let max_output_ports = p.int()? as u32;
    let change_mask = p.long()? as u64;
    let n_input_ports = p.int()? as u32;
    let n_output_ports = p.int()? as u32;
    let state = node_state(p.id()?);
    let error = p.string()?;
    let props = parse_dict(&mut p)?;
    let params = parse_params(&mut p)?;
    Ok((
        change_mask,
        NodeInfo {
            id,
            max_input_ports,
            max_output_ports,
            n_input_ports,
            n_output_ports,
            state,
            error,
            props,
            params,
        },
    ))
}

/// `device_demarshal_info`.
pub(crate) fn device_info(body: &[u8]) -> Result<(u64, DeviceInfo), PodError> {
    let mut p = arguments(body)?;
    let id = p.int()? as u32;
    let change_mask = p.long()? as u64;
    let props = parse_dict(&mut p)?;
    let params = parse_params(&mut p)?;
    Ok((change_mask, DeviceInfo { id, props, params }))
}

/// `port_demarshal_info`.
pub(crate) fn port_info(body: &[u8]) -> Result<(u64, PortInfo), PodError> {
    let mut p = arguments(body)?;
    let id = p.int()? as u32;
    let direction = Direction::from_u32(p.int()? as u32);
    let change_mask = p.long()? as u64;
    let props = parse_dict(&mut p)?;
    let params = parse_params(&mut p)?;
    Ok((
        change_mask,
        PortInfo {
            id,
            direction,
            props,
            params,
        },
    ))
}

/// `link_demarshal_info`.
pub(crate) fn link_info(body: &[u8]) -> Result<(u64, LinkInfo), PodError> {
    let mut p = arguments(body)?;
    let id = p.int()? as u32;
    let output_node_id = p.int()? as u32;
    let output_port_id = p.int()? as u32;
    let input_node_id = p.int()? as u32;
    let input_port_id = p.int()? as u32;
    let change_mask = p.long()? as u64;
    let state = link_state(p.int()?);
    let error = p.string()?;
    let format = match p.pod()? {
        Pod::None => None,
        pod => Some(pod),
    };
    let props = parse_dict(&mut p)?;
    Ok((
        change_mask,
        LinkInfo {
            id,
            output_node_id,
            output_port_id,
            input_node_id,
            input_port_id,
            state,
            error,
            format,
            props,
        },
    ))
}

/// `client_demarshal_info`.
pub(crate) fn client_info(body: &[u8]) -> Result<(u64, ClientInfo), PodError> {
    let mut p = arguments(body)?;
    let id = p.int()? as u32;
    let change_mask = p.long()? as u64;
    let props = parse_dict(&mut p)?;
    Ok((change_mask, ClientInfo { id, props }))
}

/// `client_demarshal_permissions`: `(index, [(id, permissions)])`.
pub(crate) fn client_permissions(body: &[u8]) -> Result<(u32, Vec<(u32, u32)>), PodError> {
    let mut p = arguments(body)?;
    let index = p.int()? as u32;
    let mut list = p.push_struct()?;
    let count = list.int()?;
    if !(0..=MAX_PERMISSIONS).contains(&count) {
        return Err(PodError::Invalid(format!("{count} permissions")));
    }
    let mut permissions = Vec::with_capacity(count as usize);
    for _ in 0..count {
        let id = list.int()? as u32;
        let bits = list.int()? as u32;
        permissions.push((id, bits));
    }
    Ok((index, permissions))
}

/// A metadata `property` event with its NULLs kept.
pub(crate) struct RawProperty {
    pub subject: u32,
    pub key: Option<String>,
    pub value_type: Option<String>,
    pub value: Option<String>,
}

/// `metadata_demarshal_property`.
pub(crate) fn metadata_property(body: &[u8]) -> Result<RawProperty, PodError> {
    let mut p = arguments(body)?;
    Ok(RawProperty {
        subject: p.int()? as u32,
        key: p.string()?,
        value_type: p.string()?,
        value: p.string()?,
    })
}

/// A metadata property as the proxy keeps it.
pub(crate) fn metadata_entry(
    subject: u32,
    key: String,
    value_type: Option<String>,
    value: String,
) -> MetadataProperty {
    MetadataProperty {
        subject,
        key,
        value_type: value_type.unwrap_or_default(),
        value,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dict_round_trip() {
        let props = Properties::from_pairs([("a", "1"), ("b", "pointer:0x1")]);
        let body = client_update_properties(&props);
        let mut p = arguments(&body).unwrap();
        let parsed = parse_dict(&mut p).unwrap();
        assert_eq!(parsed.get("a"), Some("1"));
        assert_eq!(parsed.get("b"), Some(""));
    }

    #[test]
    fn footer_is_found_after_the_arguments() {
        let mut body = core_sync(0, 5);
        assert_eq!(footer_generation(&body), None);
        append_generation_footer(&mut body, 42);
        assert_eq!(footer_generation(&body), Some(42));
    }
}
