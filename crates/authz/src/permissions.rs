macro_rules! permission_set {
    (
        $(#[$permission_meta:meta])*
        permission $permission:ident;
        $(#[$set_meta:meta])*
        set $set:ident;
        // `$name` is a `tt`: a `literal` fragment reaches a derive inside a group
        // without delimiters, and the schema derive then does not read the `rename`.
        // `$revision` is the event revision that added the permission (ADR 0216).
        $( $variant:ident = $bit:literal => $name:tt since $revision:literal, )+
    ) => {
        $(#[$permission_meta])*
        #[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
        #[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
        #[cfg_attr(feature = "utoipa", derive(utoipa::ToSchema))]
        pub enum $permission {
            $(
                #[cfg_attr(feature = "serde", serde(rename = $name))]
                $variant = $bit,
            )+
        }

        impl $permission {
            pub const ALL: &'static [Self] = &[$(Self::$variant,)+];

            pub const fn name(self) -> &'static str {
                match self {
                    $(Self::$variant => $name,)+
                }
            }

            /// The event revision that added the permission. A reader of an earlier
            /// revision does not receive its name (ADR 0216).
            pub const fn revision(self) -> u32 {
                match self {
                    $(Self::$variant => $revision,)+
                }
            }

            const fn mask(self) -> u64 {
                1 << (self as u8)
            }
        }

        $(#[$set_meta])*
        #[derive(Clone, Copy, PartialEq, Eq, Hash, Default)]
        pub struct $set(u64);

        impl $set {
            pub const EMPTY: Self = Self(0);
            pub const ALL: Self = Self(0 $(| (1 << $bit))+);

            /// Returns `None` when `bits` has a bit that names no permission.
            pub const fn from_bits(bits: u64) -> Option<Self> {
                if bits & !Self::ALL.0 == 0 {
                    Some(Self(bits))
                } else {
                    None
                }
            }

            pub const fn bits(self) -> u64 {
                self.0
            }

            pub const fn is_empty(self) -> bool {
                self.0 == 0
            }

            pub const fn contains(self, permission: $permission) -> bool {
                self.0 & permission.mask() != 0
            }

            pub const fn contains_all(self, other: Self) -> bool {
                other.0 & !self.0 == 0
            }

            pub const fn union(self, other: Self) -> Self {
                Self(self.0 | other.0)
            }

            pub const fn intersection(self, other: Self) -> Self {
                Self(self.0 & other.0)
            }

            pub const fn difference(self, other: Self) -> Self {
                Self(self.0 & !other.0)
            }

            pub const fn with(self, permission: $permission) -> Self {
                Self(self.0 | permission.mask())
            }

            /// The permissions that a reader of the event revision `revision` knows.
            pub const fn known_at(revision: u32) -> Self {
                Self(0 $(| if revision.checked_sub($revision).is_some() { 1 << $bit } else { 0 })+)
            }

            /// The permissions of the set that a reader of `revision` receives.
            pub const fn seen_at(self, revision: u32) -> Self {
                self.intersection(Self::known_at(revision))
            }

            /// The set after a write of the whole set `written` by a writer of `revision`:
            /// a permission that the writer does not know keeps its value.
            pub const fn written_at(self, written: Self, revision: u32) -> Self {
                let known = Self::known_at(revision);
                self.difference(known).union(written.intersection(known))
            }

            pub fn iter(self) -> impl Iterator<Item = $permission> {
                $permission::ALL
                    .iter()
                    .copied()
                    .filter(move |permission| self.contains(*permission))
            }
        }

        impl From<$permission> for $set {
            fn from(permission: $permission) -> Self {
                Self(permission.mask())
            }
        }

        impl FromIterator<$permission> for $set {
            fn from_iter<I: IntoIterator<Item = $permission>>(permissions: I) -> Self {
                permissions
                    .into_iter()
                    .fold(Self::EMPTY, |set, permission| set.with(permission))
            }
        }

        impl std::fmt::Debug for $set {
            fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                formatter
                    .debug_set()
                    .entries(self.iter().map($permission::name))
                    .finish()
            }
        }
    };
}

permission_set! {
    /// A permission that acts on the whole server. The number is the bit of the stored set.
    /// `use_soundboard` is stored nowhere since event revision 30, when the workspace
    /// permission `play_sounds` replaced it: a server of that revision states it only in the
    /// permissions of an account of its own that plays sounds somewhere (ADR 0312).
    permission ServerPermission;
    /// A set of server permissions.
    set ServerPermissions;
    Administrator = 0 => "administrator" since 0,
    CreateWorkspace = 1 => "create_workspace" since 0,
    CreateInvites = 2 => "create_invites" since 0,
    ApproveJoinRequests = 3 => "approve_join_requests" since 0,
    BanMembers = 4 => "ban_members" since 0,
    ViewServerAuditLog = 5 => "view_server_audit_log" since 0,
    UseSoundboard = 6 => "use_soundboard" since 27,
    ManageSoundboard = 7 => "manage_soundboard" since 27,
}

permission_set! {
    /// A permission inside one workspace. The number is the bit of the stored set.
    permission WorkspacePermission;
    /// A set of workspace permissions.
    set WorkspacePermissions;
    ViewChannel = 0 => "view_channel" since 0,
    ManageRoles = 1 => "manage_roles" since 0,
    ManageChannel = 2 => "manage_channel" since 0,
    ManageMessages = 3 => "manage_messages" since 0,
    MentionEveryone = 4 => "mention_everyone" since 0,
    ManageGlossary = 5 => "manage_glossary" since 0,
    RecordCalls = 6 => "record_calls" since 0,
    ManageRecordings = 7 => "manage_recordings" since 0,
    ExportChannel = 8 => "export_channel" since 0,
    MoveMembers = 9 => "move_members" since 0,
    MuteMembers = 10 => "mute_members" since 0,
    DeafenMembers = 11 => "deafen_members" since 0,
    DisconnectMembers = 12 => "disconnect_members" since 0,
    LockRoom = 13 => "lock_room" since 0,
    RunMeetingMode = 14 => "run_meeting_mode" since 0,
    ViewAuditEntries = 15 => "view_audit_entries" since 0,
    AdmitToFullCall = 16 => "admit_to_full_call" since 0,
    SendMessages = 17 => "send_messages" since 0,
    SendMessagesInThreads = 18 => "send_messages_in_threads" since 0,
    CreateThreads = 19 => "create_threads" since 0,
    ReadMessageHistory = 20 => "read_message_history" since 0,
    AttachFiles = 21 => "attach_files" since 0,
    AddReactions = 22 => "add_reactions" since 0,
    MentionRoles = 23 => "mention_roles" since 0,
    Connect = 24 => "connect" since 0,
    Speak = 25 => "speak" since 0,
    Video = 26 => "video" since 0,
    ShareScreen = 27 => "share_screen" since 0,
    UseVoiceActivity = 28 => "use_voice_activity" since 0,
    SetCallUserLimit = 29 => "set_call_user_limit" since 0,
    SetVoiceChannelStatus = 30 => "set_voice_channel_status" since 0,
    PlaySounds = 31 => "play_sounds" since 30,
}

impl ServerPermission {
    /// Whether a server role or a rule of one account of a server of the event revision
    /// `revision` can hold the permission.
    pub const fn is_given_at(self, revision: u32) -> bool {
        match self {
            Self::UseSoundboard => {
                self.revision() <= revision && revision < WorkspacePermission::PlaySounds.revision()
            }
            _ => self.revision() <= revision,
        }
    }
}

impl WorkspacePermissions {
    /// Channel actions that members could use before separate use permissions.
    pub const CHANNEL_USE_DEFAULT: Self = Self::EMPTY
        .with(WorkspacePermission::SendMessages)
        .with(WorkspacePermission::SendMessagesInThreads)
        .with(WorkspacePermission::CreateThreads)
        .with(WorkspacePermission::ReadMessageHistory)
        .with(WorkspacePermission::AttachFiles)
        .with(WorkspacePermission::AddReactions)
        .with(WorkspacePermission::MentionRoles)
        .with(WorkspacePermission::Connect)
        .with(WorkspacePermission::Speak)
        .with(WorkspacePermission::Video)
        .with(WorkspacePermission::ShareScreen)
        .with(WorkspacePermission::UseVoiceActivity)
        .with(WorkspacePermission::SetVoiceChannelStatus);

    /// The permissions of the "everyone" role of a new workspace.
    pub const EVERYONE_DEFAULT: Self = Self::CHANNEL_USE_DEFAULT
        .with(WorkspacePermission::ViewChannel)
        .with(WorkspacePermission::LockRoom)
        .with(WorkspacePermission::RunMeetingMode);
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The revision of each permission is fixed: a reader of that revision or later receives
    /// its name, an earlier one does not, and an earlier writer does not change it.
    #[test]
    fn each_permission_has_the_revision_that_added_it() {
        let since: Vec<(&str, u32)> = ServerPermission::ALL
            .iter()
            .map(|permission| (permission.name(), permission.revision()))
            .filter(|(_, revision)| *revision != 0)
            .collect();
        assert_eq!(since, [("use_soundboard", 27), ("manage_soundboard", 27)]);
        let since: Vec<(&str, u32)> = WorkspacePermission::ALL
            .iter()
            .map(|permission| (permission.name(), permission.revision()))
            .filter(|(_, revision)| *revision != 0)
            .collect();
        assert_eq!(since, [("play_sounds", 30)]);
        let soundboard = ServerPermissions::from_iter([
            ServerPermission::UseSoundboard,
            ServerPermission::ManageSoundboard,
        ]);
        assert_eq!(
            ServerPermissions::known_at(26),
            ServerPermissions::ALL.difference(soundboard)
        );
        assert_eq!(
            ServerPermissions::known_at(0),
            ServerPermissions::known_at(26)
        );
        assert_eq!(ServerPermissions::known_at(27), ServerPermissions::ALL);
        let play: WorkspacePermissions = WorkspacePermission::PlaySounds.into();
        let without_play = WorkspacePermissions::ALL.difference(play);
        assert_eq!(WorkspacePermissions::known_at(0), without_play);
        assert_eq!(WorkspacePermissions::known_at(29), without_play);
        assert_eq!(
            WorkspacePermissions::known_at(30),
            WorkspacePermissions::ALL
        );
        let held = soundboard.with(ServerPermission::CreateInvites);
        assert_eq!(held.seen_at(26), ServerPermission::CreateInvites.into());
        assert_eq!(held.seen_at(27), held);
        let written = ServerPermissions::from(ServerPermission::BanMembers);
        assert_eq!(
            held.written_at(written, 26),
            soundboard.with(ServerPermission::BanMembers)
        );
        assert_eq!(held.written_at(written, 27), written);
    }

    /// The server permission to play sounds is given up to revision 29, and the workspace
    /// permission replaces it from revision 30.
    #[test]
    fn use_soundboard_is_given_only_before_play_sounds() {
        let given = |revision| {
            ServerPermission::ALL
                .iter()
                .filter(|permission| permission.is_given_at(revision))
                .count()
        };
        for (revision, count) in [(0, 6), (26, 6), (27, 8), (29, 8), (30, 7), (31, 7)] {
            assert_eq!(given(revision), count, "{revision}");
        }
        assert!(ServerPermission::UseSoundboard.is_given_at(29));
        assert!(!ServerPermission::UseSoundboard.is_given_at(30));
    }

    #[test]
    fn stored_bits_are_stable() {
        let server: Vec<(u64, &str)> = ServerPermission::ALL
            .iter()
            .map(|permission| {
                (
                    ServerPermissions::from(*permission).bits(),
                    permission.name(),
                )
            })
            .collect();
        assert_eq!(
            server,
            [
                (1, "administrator"),
                (2, "create_workspace"),
                (4, "create_invites"),
                (8, "approve_join_requests"),
                (16, "ban_members"),
                (32, "view_server_audit_log"),
                (64, "use_soundboard"),
                (128, "manage_soundboard"),
            ]
        );
        let workspace: Vec<(u64, &str)> = WorkspacePermission::ALL
            .iter()
            .map(|permission| {
                (
                    WorkspacePermissions::from(*permission).bits(),
                    permission.name(),
                )
            })
            .collect();
        assert_eq!(
            workspace,
            [
                (1 << 0, "view_channel"),
                (1 << 1, "manage_roles"),
                (1 << 2, "manage_channel"),
                (1 << 3, "manage_messages"),
                (1 << 4, "mention_everyone"),
                (1 << 5, "manage_glossary"),
                (1 << 6, "record_calls"),
                (1 << 7, "manage_recordings"),
                (1 << 8, "export_channel"),
                (1 << 9, "move_members"),
                (1 << 10, "mute_members"),
                (1 << 11, "deafen_members"),
                (1 << 12, "disconnect_members"),
                (1 << 13, "lock_room"),
                (1 << 14, "run_meeting_mode"),
                (1 << 15, "view_audit_entries"),
                (1 << 16, "admit_to_full_call"),
                (1 << 17, "send_messages"),
                (1 << 18, "send_messages_in_threads"),
                (1 << 19, "create_threads"),
                (1 << 20, "read_message_history"),
                (1 << 21, "attach_files"),
                (1 << 22, "add_reactions"),
                (1 << 23, "mention_roles"),
                (1 << 24, "connect"),
                (1 << 25, "speak"),
                (1 << 26, "video"),
                (1 << 27, "share_screen"),
                (1 << 28, "use_voice_activity"),
                (1 << 29, "set_call_user_limit"),
                (1 << 30, "set_voice_channel_status"),
                (1 << 31, "play_sounds"),
            ]
        );
    }

    #[test]
    fn from_bits_rejects_unknown_bits() {
        assert_eq!(
            ServerPermissions::from_bits(0),
            Some(ServerPermissions::EMPTY)
        );
        assert_eq!(
            ServerPermissions::from_bits(255),
            Some(ServerPermissions::ALL)
        );
        assert_eq!(ServerPermissions::from_bits(256), None);
        assert_eq!(
            WorkspacePermissions::from_bits(0xFFFF_FFFF),
            Some(WorkspacePermissions::ALL)
        );
        assert_eq!(WorkspacePermissions::from_bits(0x1_0000_0000), None);
    }

    #[test]
    fn set_operations() {
        let lock = WorkspacePermissions::from(WorkspacePermission::LockRoom);
        let both = lock.with(WorkspacePermission::ManageRoles);
        assert!(both.contains(WorkspacePermission::ManageRoles));
        assert!(both.contains_all(lock));
        assert!(!lock.contains_all(both));
        assert_eq!(
            both.difference(lock),
            WorkspacePermission::ManageRoles.into()
        );
        assert_eq!(both.intersection(lock), lock);
        assert_eq!(lock.union(both), both);
        assert_eq!(
            both.iter().collect::<Vec<_>>(),
            [
                WorkspacePermission::ManageRoles,
                WorkspacePermission::LockRoom
            ]
        );
        assert_eq!(both.iter().collect::<WorkspacePermissions>(), both);
        assert!(WorkspacePermissions::EMPTY.is_empty());
    }

    #[test]
    fn everyone_default_matches_the_member_defaults() {
        assert_eq!(
            WorkspacePermissions::EVERYONE_DEFAULT
                .iter()
                .collect::<Vec<_>>(),
            [
                WorkspacePermission::ViewChannel,
                WorkspacePermission::LockRoom,
                WorkspacePermission::RunMeetingMode,
                WorkspacePermission::SendMessages,
                WorkspacePermission::SendMessagesInThreads,
                WorkspacePermission::CreateThreads,
                WorkspacePermission::ReadMessageHistory,
                WorkspacePermission::AttachFiles,
                WorkspacePermission::AddReactions,
                WorkspacePermission::MentionRoles,
                WorkspacePermission::Connect,
                WorkspacePermission::Speak,
                WorkspacePermission::Video,
                WorkspacePermission::ShareScreen,
                WorkspacePermission::UseVoiceActivity,
                WorkspacePermission::SetVoiceChannelStatus,
            ]
        );
    }
}
