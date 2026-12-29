//! What a session says about itself, and what it is told about the program.

/// What the server says about a session when it begins, see
/// [`Connection::session`](crate::Connection::session).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
#[non_exhaustive]
pub struct Session {
    /// Its number in the view `v$session`, where the serial number belongs to it too.
    pub id: u32,
    pub serial: u32,
    /// The service that was connected to.
    pub service: String,
    pub instance: String,
    pub database: String,
    /// Something to tell the user, such as that the password will expire soon.
    pub warning: Option<String>,
}

/// Tells whoever looks after the database what a connection is doing. It shows in `v$session`, in
/// traces and in reports, see [`Connection::tag`](crate::Connection::tag).
///
/// Each has up to 64 bytes. An empty text removes one.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Tags {
    pub(crate) module: Option<String>,
    pub(crate) action: Option<String>,
    pub(crate) client_id: Option<String>,
    pub(crate) client_info: Option<String>,
    pub(crate) operation: Option<String>,
}

macro_rules! tags {
    ($($(#[$doc:meta])* $name:ident)*) => { $(
        $(#[$doc])*
        pub fn $name(mut self, $name: impl Into<String>) -> Self {
            self.$name = Some($name.into());
            self
        }
    )* };
}

impl Tags {
    tags! {
        /// The program, or a part of it.
        module
        /// What it does now.
        action
        /// The user that it does this for.
        client_id
        client_info
        /// The name of a database operation, since 12.1.
        operation
    }

    /// Takes over what is newer.
    pub(crate) fn merge(&mut self, newer: Tags) {
        let Tags { module, action, client_id, client_info, operation } = newer;
        for (old, new) in [
            (&mut self.module, module),
            (&mut self.action, action),
            (&mut self.client_id, client_id),
            (&mut self.client_info, client_info),
            (&mut self.operation, operation),
        ] {
            if new.is_some() {
                *old = new;
            }
        }
    }
}

/// A right of an administrator, which has to be asked for when logging in.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum Privilege {
    SysDba,
    SysOper,
    SysAsm,
    SysBackup,
    SysDg,
    SysKm,
    SysRac,
}

impl Privilege {
    pub(crate) fn flag(self) -> u32 {
        match self {
            Privilege::SysDba => 0x20,
            Privilege::SysOper => 0x40,
            Privilege::SysAsm => 0x40_0000,
            Privilege::SysBackup => 0x100_0000,
            Privilege::SysDg => 0x200_0000,
            Privilege::SysKm => 0x400_0000,
            Privilege::SysRac => 0x800_0000,
        }
    }

    /// `sysdba` and so on.
    pub(crate) fn from_name(name: &str) -> Option<Self> {
        Some(match &*name.to_lowercase() {
            "sysdba" => Privilege::SysDba,
            "sysoper" => Privilege::SysOper,
            "sysasm" => Privilege::SysAsm,
            "sysbackup" => Privilege::SysBackup,
            "sysdg" => Privilege::SysDg,
            "syskm" => Privilege::SysKm,
            "sysrac" => Privilege::SysRac,
            _ => return None,
        })
    }
}
