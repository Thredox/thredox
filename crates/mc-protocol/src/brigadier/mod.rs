mod parser;

use crate::error::ProtocolError;
use crate::string::{read_string, write_string};
use crate::varint::{read_varint, write_varint};
use bytes::{BufMut, Bytes, BytesMut};
use parser::{fallback_inject_declare_commands, read_wire_node};

/// Represents a single suggestion in a TabComplete / CommandSuggestionsResponse.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CommandSuggestion {
    pub text: String,
    pub tooltip: Option<String>,
}

/// Serverbound TabComplete / CommandSuggestionsRequest (1.13+).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CommandSuggestionsRequest {
    pub transaction_id: i32,
    pub text: String,
}

impl CommandSuggestionsRequest {
    pub fn decode(mut buf: Bytes) -> Result<Self, ProtocolError> {
        let transaction_id = read_varint(&mut buf)?;
        let text = read_string(&mut buf, 32767)?;
        Ok(Self {
            transaction_id,
            text,
        })
    }

    /// Decodes `CommandSuggestionsRequest` (`>= 1.13`) or legacy `TabComplete` (`1.7.2`–`1.12.2`).
    pub fn decode_for_protocol(
        mut buf: Bytes,
        protocol_version: i32,
    ) -> Result<Self, ProtocolError> {
        if protocol_version >= 393 {
            return Self::decode(buf);
        }
        let text = read_string(&mut buf, 32767)?;
        Ok(Self {
            transaction_id: 0,
            text,
        })
    }

    pub fn encode(&self) -> Bytes {
        let mut buf = BytesMut::with_capacity(16 + self.text.len());
        write_varint(&mut buf, self.transaction_id);
        write_string(&mut buf, &self.text);
        buf.freeze()
    }
}

/// Clientbound TabComplete / CommandSuggestionsResponse (1.13+).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CommandSuggestionsResponse {
    pub transaction_id: i32,
    pub start: i32,
    pub length: i32,
    pub suggestions: Vec<CommandSuggestion>,
}

impl CommandSuggestionsResponse {
    pub fn encode(&self) -> Bytes {
        let mut buf = BytesMut::with_capacity(64);
        write_varint(&mut buf, self.transaction_id);
        write_varint(&mut buf, self.start);
        write_varint(&mut buf, self.length);
        write_varint(&mut buf, self.suggestions.len() as i32);

        for s in &self.suggestions {
            write_string(&mut buf, &s.text);
            buf.put_u8(0);
        }
        buf.freeze()
    }

    /// Encodes legacy TabCompleteResponse (1.7.2 - 1.12.2): `[count: VarInt][matches: String...]`.
    pub fn encode_legacy(&self) -> Bytes {
        let mut buf = BytesMut::with_capacity(64);
        write_varint(&mut buf, self.suggestions.len() as i32);
        for s in &self.suggestions {
            write_string(&mut buf, &s.text);
        }
        buf.freeze()
    }
}

/// Represents a proxy command and its child subcommands to inject into DeclareCommands.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProxyCommandTree<'a> {
    pub name: &'a str,
    pub children: Vec<&'a str>,
}

/// Represents a single deserialized node in a Brigadier command graph.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WireCommandNode {
    pub flags: u8,
    pub children: Vec<i32>,
    pub redirect: Option<i32>,
    pub name: Option<String>,
    pub raw_argument_data: Bytes,
}

impl WireCommandNode {
    pub fn is_root(&self) -> bool {
        (self.flags & 0x03) == 0
    }

    pub fn is_literal(&self) -> bool {
        (self.flags & 0x03) == 1
    }

    pub fn is_argument(&self) -> bool {
        (self.flags & 0x03) == 2
    }
}

/// Parses the full DeclareCommands command graph into nodes and `root_index`.
pub fn parse_command_graph(
    payload: &[u8],
    protocol_version: i32,
) -> Result<(Vec<WireCommandNode>, i32), ProtocolError> {
    let mut buf = payload;
    let node_count = read_varint(&mut buf)?;
    if node_count <= 0 || (node_count as usize) > buf.len().min(100_000) {
        return Err(ProtocolError::Incomplete);
    }
    let node_count = node_count as usize;
    let mut nodes = Vec::with_capacity(node_count + 16);
    for _ in 0..node_count {
        nodes.push(read_wire_node(&mut buf, protocol_version)?);
    }
    let root_index = read_varint(&mut buf)?;
    Ok((nodes, root_index))
}

/// Serializes a Brigadier command graph into wire bytes.
pub fn serialize_command_graph(nodes: &[WireCommandNode], root_index: i32) -> Bytes {
    let mut buf = BytesMut::with_capacity(nodes.len() * 32 + 16);
    write_varint(&mut buf, nodes.len() as i32);
    for node in nodes {
        buf.put_u8(node.flags);
        write_varint(&mut buf, node.children.len() as i32);
        for &child in &node.children {
            write_varint(&mut buf, child);
        }
        if let Some(redirect) = node.redirect {
            write_varint(&mut buf, redirect);
        }
        if let Some(ref name) = node.name {
            write_string(&mut buf, name);
        }
        if !node.raw_argument_data.is_empty() {
            buf.put_slice(&node.raw_argument_data);
        }
    }
    write_varint(&mut buf, root_index);
    buf.freeze()
}

/// Injects proxy commands and their subcommands into a backend DeclareCommands packet payload,
/// resolving `root_index` and eliminating clashing duplicate commands.
pub fn inject_proxy_commands_into_declare_commands(
    declare_commands_payload: &[u8],
    commands: &[ProxyCommandTree],
) -> Result<Bytes, ProtocolError> {
    inject_proxy_commands_into_declare_commands_versioned(declare_commands_payload, commands, 765)
}

/// Version-aware injection with full AST command graph parsing and deduplication.
pub fn inject_proxy_commands_into_declare_commands_versioned(
    declare_commands_payload: &[u8],
    commands: &[ProxyCommandTree],
    protocol_version: i32,
) -> Result<Bytes, ProtocolError> {
    if declare_commands_payload.is_empty() || commands.is_empty() {
        return Ok(Bytes::copy_from_slice(declare_commands_payload));
    }

    if let Ok((mut nodes, root_idx)) =
        parse_command_graph(declare_commands_payload, protocol_version)
    {
        if (root_idx as usize) < nodes.len() {
            let cmd_names: std::collections::HashSet<&str> =
                commands.iter().map(|c| c.name).collect();

            // Remove existing root children that clash with proxy command names.
            let clashing_indices: std::collections::HashSet<i32> = nodes[root_idx as usize]
                .children
                .iter()
                .copied()
                .filter(|&child_idx| {
                    if let Some(child_node) = nodes.get(child_idx as usize) {
                        if let Some(ref name) = child_node.name {
                            return cmd_names.contains(name.as_str());
                        }
                    }
                    false
                })
                .collect();

            nodes[root_idx as usize]
                .children
                .retain(|c| !clashing_indices.contains(c));

            let mut next_index = nodes.len() as i32;
            for cmd in commands {
                let cmd_index = next_index;
                next_index += 1;
                nodes[root_idx as usize].children.push(cmd_index);

                let mut child_indices = Vec::with_capacity(cmd.children.len());
                for _ in 0..cmd.children.len() {
                    child_indices.push(next_index);
                    next_index += 1;
                }

                // Executable literal command root (flags = 0x05).
                nodes.push(WireCommandNode {
                    flags: 0x05,
                    children: child_indices,
                    redirect: None,
                    name: Some(cmd.name.to_string()),
                    raw_argument_data: Bytes::new(),
                });

                for &sub_name in &cmd.children {
                    nodes.push(WireCommandNode {
                        flags: 0x05,
                        children: Vec::new(),
                        redirect: None,
                        name: Some(sub_name.to_string()),
                        raw_argument_data: Bytes::new(),
                    });
                }
            }

            return Ok(serialize_command_graph(&nodes, root_idx));
        }
    }

    // Fallback when AST parsing encounters unknown modded argument parser properties.
    fallback_inject_declare_commands(declare_commands_payload, commands)
}
