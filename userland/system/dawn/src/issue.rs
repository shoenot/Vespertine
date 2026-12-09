use alloc::format;
use alloc::string::String;
use vespertine_abi::{AccessRights as R, HandleID, Invocation, VolumeOp};
use vespertine_abi::{SYSTEM_USER, SpawnCredentials, UserID};
use vstd::auth::AuthClient;
use vstd::exec::Namespace;
use vstd::prelude::*;

use crate::construct::BindingSource;
use crate::handle::Owned;

#[derive(Debug, Clone, Copy)]
pub struct Identity(UserID);

impl Identity {
    pub fn credentials(&self) -> SpawnCredentials { SpawnCredentials::User { user: self.0 } }

    pub fn user(&self) -> UserID { self.0 }
}

pub fn system() -> Identity { Identity(SYSTEM_USER) }

pub fn account(user: UserID) -> Identity { Identity(user) }

pub struct Account {
    pub identity: Identity,
    /// the account root on the volume, e.g. /Users/Dev
    pub name: String,
    pub root: String,
    pub home: String,
}

pub fn default_account(view: &Namespace) -> Result<Account, Error> {
    let info = AuthClient::connect_from(view.handle(), HandleID::NONE)?.default_user()?;
    Ok(Account { 
        identity: Identity(UserID(info.user.id)), 
        name: info.user.name().into(),
        root: info.user_root.clone(), 
        home: info.home() 
    })
}

/// export the volume path `path` as the account, so ext2 mode bits are checked as that user
pub fn export_for_user(volume: HandleID, view: &Namespace, account: &Account, path: &str, rights: R) -> Result<BindingSource, Error> {
    let source = if path == "/" { String::from("/Volumes/Root") } else { format!("/Volumes/Root{path}") };
    let op = VolumeOp::ExportSubtreeForUser {
        namespace: view.handle(),
        path_ptr: source.as_ptr() as usize,
        path_len: source.len(),
        ceiling: rights,
        user: account.identity.user(),
    };
    let grant = Owned::new(HandleID(vsys::sys_invoke(volume, &Invocation::Volume(op))?));
    Ok(BindingSource::Tree { grant, here: rights.directory_operations(), below: rights })
}

pub fn export_home(volume: HandleID, view: &Namespace, account: &Account, rights: R) -> Result<BindingSource, Error> {
    export_for_user(volume, view, account, &account.home, rights)
}
