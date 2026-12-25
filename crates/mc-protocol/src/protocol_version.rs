/// Represents a Minecraft network protocol version (e.g. 1.7.2 [4] to 26.3 [777]).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct ProtocolVersion(pub i32);

impl ProtocolVersion {
    pub const MINIMUM: i32 = 4; // 1.7.2
    pub const MAXIMUM: i32 = 777; // 26.3
    pub const SUPPORTED_VERSION_STRING: &'static str = "1.7.2 - 26.3";

    // Well-known Minecraft protocol version constants.
    pub const V1_7_2: ProtocolVersion = ProtocolVersion(4);
    pub const V1_7_6: ProtocolVersion = ProtocolVersion(5);
    pub const V1_8: ProtocolVersion = ProtocolVersion(47);
    pub const V1_9: ProtocolVersion = ProtocolVersion(107);
    pub const V1_9_1: ProtocolVersion = ProtocolVersion(108);
    pub const V1_9_2: ProtocolVersion = ProtocolVersion(109);
    pub const V1_9_4: ProtocolVersion = ProtocolVersion(110);
    pub const V1_10: ProtocolVersion = ProtocolVersion(210);
    pub const V1_11: ProtocolVersion = ProtocolVersion(315);
    pub const V1_11_1: ProtocolVersion = ProtocolVersion(316);
    pub const V1_12: ProtocolVersion = ProtocolVersion(335);
    pub const V1_12_1: ProtocolVersion = ProtocolVersion(338);
    pub const V1_12_2: ProtocolVersion = ProtocolVersion(340);
    pub const V1_13: ProtocolVersion = ProtocolVersion(393);
    pub const V1_13_1: ProtocolVersion = ProtocolVersion(401);
    pub const V1_13_2: ProtocolVersion = ProtocolVersion(404);
    pub const V1_14: ProtocolVersion = ProtocolVersion(477);
    pub const V1_14_4: ProtocolVersion = ProtocolVersion(498);
    pub const V1_15: ProtocolVersion = ProtocolVersion(573);
    pub const V1_15_2: ProtocolVersion = ProtocolVersion(578);
    pub const V1_16: ProtocolVersion = ProtocolVersion(735);
    pub const V1_16_1: ProtocolVersion = ProtocolVersion(736);
    pub const V1_16_2: ProtocolVersion = ProtocolVersion(751);
    pub const V1_16_3: ProtocolVersion = ProtocolVersion(753);
    pub const V1_16_5: ProtocolVersion = ProtocolVersion(754);
    pub const V1_17: ProtocolVersion = ProtocolVersion(755);
    pub const V1_17_1: ProtocolVersion = ProtocolVersion(756);
    pub const V1_18: ProtocolVersion = ProtocolVersion(757);
    pub const V1_18_2: ProtocolVersion = ProtocolVersion(758);
    pub const V1_19: ProtocolVersion = ProtocolVersion(759);
    pub const V1_19_1: ProtocolVersion = ProtocolVersion(760);
    pub const V1_19_2: ProtocolVersion = ProtocolVersion(760);
    pub const V1_19_3: ProtocolVersion = ProtocolVersion(761);
    pub const V1_19_4: ProtocolVersion = ProtocolVersion(762);
    pub const V1_20: ProtocolVersion = ProtocolVersion(763);
    pub const V1_20_1: ProtocolVersion = ProtocolVersion(763);
    pub const V1_20_2: ProtocolVersion = ProtocolVersion(764);
    pub const V1_20_3: ProtocolVersion = ProtocolVersion(765);
    pub const V1_20_4: ProtocolVersion = ProtocolVersion(765);
    pub const V1_20_5: ProtocolVersion = ProtocolVersion(766);
    pub const V1_20_6: ProtocolVersion = ProtocolVersion(766);
    pub const V1_21: ProtocolVersion = ProtocolVersion(767);
    pub const V1_21_1: ProtocolVersion = ProtocolVersion(767);
    pub const V1_21_2: ProtocolVersion = ProtocolVersion(768);
    pub const V1_21_3: ProtocolVersion = ProtocolVersion(768);
    pub const V1_21_4: ProtocolVersion = ProtocolVersion(769);
    pub const V1_21_5: ProtocolVersion = ProtocolVersion(770);
    pub const V1_21_6: ProtocolVersion = ProtocolVersion(771);
    pub const V1_21_7: ProtocolVersion = ProtocolVersion(772);
    pub const V1_21_9: ProtocolVersion = ProtocolVersion(773);
    pub const V1_21_11: ProtocolVersion = ProtocolVersion(774);
    pub const V26_1: ProtocolVersion = ProtocolVersion(775);
    pub const V26_2: ProtocolVersion = ProtocolVersion(776);
    pub const V26_3: ProtocolVersion = ProtocolVersion(777);

    pub fn from_protocol(protocol: i32) -> Self {
        ProtocolVersion(protocol)
    }

    #[inline]
    pub fn protocol(&self) -> i32 {
        self.0
    }

    #[inline]
    pub fn is_supported(&self) -> bool {
        (Self::MINIMUM..=Self::MAXIMUM).contains(&self.0)
    }

    #[inline]
    pub fn has_configuration_state(&self) -> bool {
        self.0 >= 764 // 1.20.2+
    }

    #[inline]
    pub fn has_compression(&self) -> bool {
        self.0 >= 47 // 1.8+
    }

    #[inline]
    pub fn has_session_id_in_login(&self) -> bool {
        self.0 >= 776 // 26.2+ & 26.3
    }

    #[inline]
    pub fn has_brigadier_commands(&self) -> bool {
        self.0 >= 393 // 1.13+
    }

    #[inline]
    pub fn has_chat_signing(&self) -> bool {
        self.0 >= 759 // 1.19+
    }

    pub fn name(&self) -> &'static str {
        match self.0 {
            4 => "1.7.2 - 1.7.5",
            5 => "1.7.6 - 1.7.10",
            47 => "1.8 - 1.8.9",
            107..=110 => "1.9.x",
            210 => "1.10.x",
            315 | 316 => "1.11.x",
            335..=340 => "1.12.x",
            393..=404 => "1.13.x",
            477..=498 => "1.14.x",
            573..=578 => "1.15.x",
            735..=754 => "1.16.x",
            755 | 756 => "1.17.x",
            757 | 758 => "1.18.x",
            759..=762 => "1.19.x",
            763 => "1.20 - 1.20.1",
            764 => "1.20.2",
            765 => "1.20.3 - 1.20.4",
            766 => "1.20.5 - 1.20.6",
            767 => "1.21 - 1.21.1",
            768 => "1.21.2 - 1.21.3",
            769 => "1.21.4",
            770 => "1.21.5",
            771 => "1.21.6",
            772 => "1.21.7 - 1.21.8",
            773 => "1.21.9 - 1.21.10",
            774 => "1.21.11",
            775 => "26.1",
            776 => "26.2",
            777 => "26.3",
            _ => "Minecraft",
        }
    }
}
