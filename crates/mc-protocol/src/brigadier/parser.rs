use super::{ProxyCommandTree, WireCommandNode};
use crate::error::ProtocolError;
use crate::string::{read_string, write_string};
use crate::varint::{peek_varint, read_varint, write_varint};
use bytes::{BufMut, Bytes, BytesMut};

/// Reads a single `WireCommandNode` from the buffer according to Minecraft wire protocol.
pub(super) fn read_wire_node(
    buf: &mut &[u8],
    protocol_version: i32,
) -> Result<WireCommandNode, ProtocolError> {
    if buf.is_empty() {
        return Err(ProtocolError::Incomplete);
    }
    let flags = buf[0];
    *buf = &buf[1..];

    let children_count = read_varint(buf)?;
    if children_count < 0 || (children_count as usize) > buf.len().min(100_000) {
        return Err(ProtocolError::Incomplete);
    }
    let mut children = Vec::with_capacity(children_count as usize);
    for _ in 0..children_count {
        children.push(read_varint(buf)?);
    }

    let redirect = if (flags & 0x08) != 0 {
        Some(read_varint(buf)?)
    } else {
        None
    };

    let node_type = flags & 0x03;
    let mut name = None;
    let mut raw_argument_data = Bytes::new();

    if node_type == 1 {
        name = Some(read_string(buf, 32767)?);
    } else if node_type == 2 {
        name = Some(read_string(buf, 32767)?);
        let arg_start = *buf;

        if protocol_version >= 759 {
            let parser_id = read_varint(buf)?;
            skip_parser_properties_by_id(buf, parser_id, protocol_version)?;
        } else {
            let parser_id = read_string(buf, 32767)?;
            skip_parser_properties_by_name(buf, &parser_id)?;
        }

        if (flags & 0x10) != 0 {
            let _ = read_string(buf, 32767)?;
        }

        let consumed = arg_start.len() - buf.len();
        raw_argument_data = Bytes::copy_from_slice(&arg_start[..consumed]);
    }

    Ok(WireCommandNode {
        flags,
        children,
        redirect,
        name,
        raw_argument_data,
    })
}

fn skip_numeric_properties(buf: &mut &[u8], size: usize) -> Result<(), ProtocolError> {
    if buf.is_empty() {
        return Err(ProtocolError::Incomplete);
    }
    let num_flags = buf[0];
    *buf = &buf[1..];
    if (num_flags & 0x01) != 0 {
        if buf.len() < size {
            return Err(ProtocolError::Incomplete);
        }
        *buf = &buf[size..];
    }
    if (num_flags & 0x02) != 0 {
        if buf.len() < size {
            return Err(ProtocolError::Incomplete);
        }
        *buf = &buf[size..];
    }
    Ok(())
}

fn skip_parser_properties_by_id(
    buf: &mut &[u8],
    parser_id: i32,
    protocol_version: i32,
) -> Result<(), ProtocolError> {
    if parser_id == -256 {
        // crossstitch:mod_argument wraps an inner VarInt-length payload.
        let len = read_varint(buf)? as usize;
        if buf.len() < len {
            return Err(ProtocolError::Incomplete);
        }
        *buf = &buf[len..];
        return Ok(());
    }

    match parser_id {
        0 => Ok(()),
        1 | 3 => skip_numeric_properties(buf, 4),
        2 | 4 => skip_numeric_properties(buf, 8),
        5 => {
            let _ = read_varint(buf)?;
            Ok(())
        }
        6 => {
            if buf.is_empty() {
                return Err(ProtocolError::Incomplete);
            }
            *buf = &buf[1..];
            Ok(())
        }
        _ => {
            let is_score_holder = if protocol_version >= 771 {
                parser_id == 31
            } else if protocol_version >= 765 {
                parser_id == 30
            } else {
                parser_id == 29
            };
            if is_score_holder {
                if buf.is_empty() {
                    return Err(ProtocolError::Incomplete);
                }
                *buf = &buf[1..];
                return Ok(());
            }

            let is_time = if protocol_version >= 771 {
                parser_id == 43
            } else if protocol_version >= 766 {
                parser_id == 42
            } else if protocol_version == 765 {
                parser_id == 41
            } else if protocol_version >= 761 {
                parser_id == 40
            } else {
                parser_id == 42
            };
            if is_time {
                if protocol_version >= 762 {
                    if buf.len() < 4 {
                        return Err(ProtocolError::Incomplete);
                    }
                    *buf = &buf[4..];
                }
                return Ok(());
            }

            // Resource parsers (resource_or_tag, resource, resource_selector, etc.) encode a string identifier.
            let is_resource = if protocol_version >= 771 {
                (44..=48).contains(&parser_id)
            } else if protocol_version == 770 {
                (43..=47).contains(&parser_id)
            } else if protocol_version >= 766 {
                (43..=46).contains(&parser_id)
            } else if protocol_version == 765 {
                (42..=45).contains(&parser_id)
            } else if protocol_version >= 761 {
                (41..=44).contains(&parser_id)
            } else {
                parser_id == 43 || parser_id == 44
            };
            if is_resource {
                let _ = read_string(buf, 32767)?;
                return Ok(());
            }

            let max_valid_id = if protocol_version >= 777 {
                61
            } else if protocol_version >= 771 {
                56
            } else if protocol_version == 770 {
                54
            } else if protocol_version >= 766 {
                53
            } else if protocol_version == 765 {
                49
            } else if protocol_version >= 762 {
                48
            } else {
                47
            };

            if (0..=max_valid_id).contains(&parser_id) {
                Ok(())
            } else {
                Err(ProtocolError::UnknownArgumentType(parser_id))
            }
        }
    }
}

fn skip_parser_properties_by_name(buf: &mut &[u8], name: &str) -> Result<(), ProtocolError> {
    match name {
        "brigadier:bool" => Ok(()),
        "brigadier:float" | "brigadier:integer" => skip_numeric_properties(buf, 4),
        "brigadier:double" | "brigadier:long" => skip_numeric_properties(buf, 8),
        "brigadier:string" => {
            let _ = read_varint(buf)?;
            Ok(())
        }
        "minecraft:entity" | "minecraft:score_holder" => {
            if buf.is_empty() {
                return Err(ProtocolError::Incomplete);
            }
            *buf = &buf[1..];
            Ok(())
        }
        "minecraft:game_profile"
        | "minecraft:block_pos"
        | "minecraft:column_pos"
        | "minecraft:vec3"
        | "minecraft:vec2"
        | "minecraft:block_state"
        | "minecraft:block_predicate"
        | "minecraft:item_stack"
        | "minecraft:item_predicate"
        | "minecraft:color"
        | "minecraft:component"
        | "minecraft:message"
        | "minecraft:nbt"
        | "minecraft:nbt_compound_tag"
        | "minecraft:nbt_tag"
        | "minecraft:nbt_path"
        | "minecraft:objective"
        | "minecraft:objective_criteria"
        | "minecraft:operation"
        | "minecraft:particle"
        | "minecraft:angle"
        | "minecraft:rotation"
        | "minecraft:scoreboard_slot"
        | "minecraft:swizzle"
        | "minecraft:team"
        | "minecraft:item_slot"
        | "minecraft:resource_location"
        | "minecraft:mob_effect"
        | "minecraft:function"
        | "minecraft:entity_anchor"
        | "minecraft:int_range"
        | "minecraft:float_range"
        | "minecraft:item_enchantment"
        | "minecraft:entity_summon"
        | "minecraft:dimension"
        | "minecraft:time"
        | "minecraft:uuid" => Ok(()),
        _ => Err(ProtocolError::UnknownArgumentIdentifier(name.to_string())),
    }
}

pub(super) fn fallback_inject_declare_commands(
    declare_commands_payload: &[u8],
    commands: &[ProxyCommandTree],
) -> Result<Bytes, ProtocolError> {
    let mut buf = declare_commands_payload;
    let original_node_count = read_varint(&mut buf)?;
    if original_node_count <= 0 || original_node_count > 100_000 {
        return Ok(Bytes::copy_from_slice(declare_commands_payload));
    }

    if buf.is_empty() || buf[0] != 0x00 {
        return Ok(Bytes::copy_from_slice(declare_commands_payload));
    }
    buf = &buf[1..];

    let original_children_count = read_varint(&mut buf)?;
    if original_children_count < 0 || (original_children_count as usize) > buf.len().min(100_000) {
        return Ok(Bytes::copy_from_slice(declare_commands_payload));
    }
    let mut original_children = Vec::with_capacity(original_children_count as usize);
    for _ in 0..original_children_count {
        original_children.push(read_varint(&mut buf)?);
    }

    let mut tail_idx = declare_commands_payload.len();
    if tail_idx == 0 || (declare_commands_payload[tail_idx - 1] & 0x80) != 0 {
        return Ok(Bytes::copy_from_slice(declare_commands_payload));
    }
    tail_idx -= 1;
    while tail_idx > 0 && (declare_commands_payload[tail_idx - 1] & 0x80) != 0 {
        tail_idx -= 1;
    }
    let (root_idx, root_idx_len) = match peek_varint(&declare_commands_payload[tail_idx..]) {
        Ok(res) => res,
        Err(_) => return Ok(Bytes::copy_from_slice(declare_commands_payload)),
    };

    if root_idx != 0 {
        return Ok(Bytes::copy_from_slice(declare_commands_payload));
    }

    let remaining_original_nodes = if buf.len() >= root_idx_len {
        &buf[..buf.len() - root_idx_len]
    } else {
        return Ok(Bytes::copy_from_slice(declare_commands_payload));
    };

    let mut extra_nodes = BytesMut::new();
    let mut extra_root_indices = Vec::new();
    let mut next_index = original_node_count;

    for cmd in commands {
        let cmd_index = next_index;
        next_index += 1;
        extra_root_indices.push(cmd_index);

        let mut child_indices = Vec::with_capacity(cmd.children.len());
        for _ in 0..cmd.children.len() {
            child_indices.push(next_index);
            next_index += 1;
        }

        extra_nodes.put_u8(0x05);
        write_varint(&mut extra_nodes, child_indices.len() as i32);
        for &child_idx in &child_indices {
            write_varint(&mut extra_nodes, child_idx);
        }
        write_string(&mut extra_nodes, cmd.name);

        for &sub_name in &cmd.children {
            extra_nodes.put_u8(0x05);
            write_varint(&mut extra_nodes, 0);
            write_string(&mut extra_nodes, sub_name);
        }
    }

    let new_total_count = next_index;
    let new_root_children_count = original_children_count + extra_root_indices.len() as i32;

    let mut result =
        BytesMut::with_capacity(declare_commands_payload.len() + extra_nodes.len() + 64);
    write_varint(&mut result, new_total_count);
    result.put_u8(0x00);
    write_varint(&mut result, new_root_children_count);
    for child in original_children {
        write_varint(&mut result, child);
    }
    for new_child in extra_root_indices {
        write_varint(&mut result, new_child);
    }
    result.put_slice(remaining_original_nodes);
    result.put_slice(&extra_nodes);
    write_varint(&mut result, 0);

    Ok(result.freeze())
}
