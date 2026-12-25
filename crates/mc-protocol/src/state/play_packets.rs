use crate::error::ProtocolError;
use crate::string::{read_string, write_string};
use crate::varint::{read_varint, write_varint};
use bytes::{Buf, BufMut, Bytes, BytesMut};

/// Serverbound PlayerLoaded Play packet (`1.21.4+` / protocol `>= 769`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct ServerboundPlayerLoadedPacket;

impl ServerboundPlayerLoadedPacket {
    pub fn decode(_buf: Bytes) -> Result<Self, ProtocolError> {
        Ok(Self)
    }

    pub fn encode(&self) -> Bytes {
        Bytes::new()
    }
}

/// Clientbound PostEffects packet in Configuration & Play states (`26.3+` / protocol `>= 777`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ClientboundPostEffectsPacket {
    pub post_effects: Vec<String>,
}

impl ClientboundPostEffectsPacket {
    pub fn decode(mut buf: Bytes) -> Result<Self, ProtocolError> {
        let count = read_varint(&mut buf)?;
        if !(0..=1024).contains(&count) {
            return Err(ProtocolError::StringTooLong {
                max: 1024,
                actual: count.max(0) as usize,
            });
        }
        let mut post_effects = Vec::with_capacity(count as usize);
        for _ in 0..count {
            post_effects.push(read_string(&mut buf, 32_767)?);
        }
        Ok(Self { post_effects })
    }

    pub fn encode(&self) -> Bytes {
        let mut buf = BytesMut::with_capacity(64);
        write_varint(&mut buf, self.post_effects.len() as i32);
        for key in &self.post_effects {
            write_string(&mut buf, key);
        }
        buf.freeze()
    }
}

/// Sound identifier reference in `ClientboundSoundEntityPacket`.
#[derive(Debug, Clone, PartialEq)]
pub enum SoundReference {
    /// Registry sound ID (`0..` in native ID space; wire encoding adds `+ 1` on `>= 761`).
    RegistryId(i32),
    /// Inline sound resource name + optional fixed attenuation range (`>= 761` only).
    Direct {
        name: String,
        fixed_range: Option<f32>,
    },
}

/// Clientbound SoundEntity Play packet (`1.14+` / protocol `>= 477`).
#[derive(Debug, Clone, PartialEq)]
pub struct ClientboundSoundEntityPacket {
    pub sound: SoundReference,
    pub source: i32,
    pub emitter_entity_id: i32,
    pub volume: f32,
    pub pitch: f32,
    /// Random pitch/variation seed (`1.19+` / protocol `>= 759`).
    pub seed: Option<i64>,
}

impl ClientboundSoundEntityPacket {
    pub fn decode(mut buf: Bytes, protocol: i32) -> Result<Self, ProtocolError> {
        if protocol < 477 {
            return Err(ProtocolError::Custom(format!(
                "ClientboundSoundEntityPacket unsupported for protocol {protocol}"
            )));
        }

        let raw_id = read_varint(&mut buf)?;
        let sound = if protocol >= 761 {
            if raw_id == 0 {
                let name = read_string(&mut buf, 32_767)?;
                if buf.is_empty() {
                    return Err(ProtocolError::Incomplete);
                }
                let has_range = buf.get_u8() != 0;
                let fixed_range = if has_range {
                    if buf.remaining() < 4 {
                        return Err(ProtocolError::Incomplete);
                    }
                    Some(buf.get_f32())
                } else {
                    None
                };
                SoundReference::Direct { name, fixed_range }
            } else {
                SoundReference::RegistryId(raw_id - 1)
            }
        } else {
            SoundReference::RegistryId(raw_id)
        };

        let source = read_varint(&mut buf)?;
        let emitter_entity_id = read_varint(&mut buf)?;
        if buf.remaining() < 8 {
            return Err(ProtocolError::Incomplete);
        }
        let volume = buf.get_f32();
        let pitch = buf.get_f32();
        let seed = if protocol >= 759 {
            if buf.remaining() < 8 {
                return Err(ProtocolError::Incomplete);
            }
            Some(buf.get_i64())
        } else {
            None
        };

        Ok(Self {
            sound,
            source,
            emitter_entity_id,
            volume,
            pitch,
            seed,
        })
    }

    pub fn encode(&self, protocol: i32) -> Bytes {
        let mut buf = BytesMut::with_capacity(48);
        match &self.sound {
            SoundReference::RegistryId(id) => {
                if protocol >= 761 {
                    write_varint(&mut buf, id.saturating_add(1));
                } else {
                    write_varint(&mut buf, *id);
                }
            }
            SoundReference::Direct { name, fixed_range } => {
                if protocol >= 761 {
                    write_varint(&mut buf, 0);
                    write_string(&mut buf, name);
                    match fixed_range {
                        Some(range) => {
                            buf.put_u8(1);
                            buf.put_f32(*range);
                        }
                        None => buf.put_u8(0),
                    }
                } else {
                    write_varint(&mut buf, 0);
                }
            }
        }

        write_varint(&mut buf, self.source);
        write_varint(&mut buf, self.emitter_entity_id);
        buf.put_f32(self.volume);
        buf.put_f32(self.pitch);
        if protocol >= 759 {
            buf.put_i64(self.seed.unwrap_or(0));
        }
        buf.freeze()
    }
}

/// Clientbound StopSound Play packet (`1.13+` / protocol `>= 393`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ClientboundStopSoundPacket {
    pub source: Option<i32>,
    pub sound_name: Option<String>,
}

impl ClientboundStopSoundPacket {
    pub fn decode(mut buf: Bytes) -> Result<Self, ProtocolError> {
        if buf.is_empty() {
            return Err(ProtocolError::Incomplete);
        }
        let flags = buf.get_u8();
        let source = if (flags & 0x01) != 0 {
            Some(read_varint(&mut buf)?)
        } else {
            None
        };
        let sound_name = if (flags & 0x02) != 0 {
            Some(read_string(&mut buf, 32_767)?)
        } else {
            None
        };
        Ok(Self { source, sound_name })
    }

    pub fn encode(&self) -> Bytes {
        let mut buf = BytesMut::with_capacity(32);
        let mut flags = 0u8;
        if self.source.is_some() {
            flags |= 0x01;
        }
        if self.sound_name.is_some() {
            flags |= 0x02;
        }
        buf.put_u8(flags);
        if let Some(src) = self.source {
            write_varint(&mut buf, src);
        }
        if let Some(name) = &self.sound_name {
            write_string(&mut buf, name);
        }
        buf.freeze()
    }
}

/// Chat completion mutation action in `PlayerChatCompletionPacket`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(i32)]
pub enum ChatCompletionAction {
    Add = 0,
    Remove = 1,
    Set = 2,
}

impl ChatCompletionAction {
    pub fn from_varint(val: i32) -> Result<Self, ProtocolError> {
        match val {
            0 => Ok(Self::Add),
            1 => Ok(Self::Remove),
            2 => Ok(Self::Set),
            _ => Err(ProtocolError::Custom(format!(
                "Invalid chat completion action: {val}"
            ))),
        }
    }
}

/// Clientbound PlayerChatCompletion (CustomChatCompletions) Play packet (`1.19.1+` / protocol `>= 760`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PlayerChatCompletionPacket {
    pub action: ChatCompletionAction,
    pub completions: Vec<String>,
}

impl PlayerChatCompletionPacket {
    pub fn decode(mut buf: Bytes) -> Result<Self, ProtocolError> {
        let action = ChatCompletionAction::from_varint(read_varint(&mut buf)?)?;
        let count = read_varint(&mut buf)?;
        if !(0..=32_767).contains(&count) {
            return Err(ProtocolError::StringTooLong {
                max: 32_767,
                actual: count.max(0) as usize,
            });
        }
        let mut completions = Vec::with_capacity(count as usize);
        for _ in 0..count {
            completions.push(read_string(&mut buf, 32_767)?);
        }
        Ok(Self {
            action,
            completions,
        })
    }

    pub fn encode(&self) -> Bytes {
        let mut buf = BytesMut::with_capacity(64);
        write_varint(&mut buf, self.action as i32);
        write_varint(&mut buf, self.completions.len() as i32);
        for item in &self.completions {
            write_string(&mut buf, item);
        }
        buf.freeze()
    }
}

/// Ping / Pong transaction ID packet used across Configuration (`>= 764`) and Play (`>= 755`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PingIdentifyPacket {
    pub id: i32,
}

impl PingIdentifyPacket {
    pub fn decode(mut buf: Bytes) -> Result<Self, ProtocolError> {
        if buf.remaining() < 4 {
            return Err(ProtocolError::Incomplete);
        }
        Ok(Self { id: buf.get_i32() })
    }

    pub fn encode(&self) -> Bytes {
        let mut buf = BytesMut::with_capacity(4);
        buf.put_i32(self.id);
        buf.freeze()
    }
}
