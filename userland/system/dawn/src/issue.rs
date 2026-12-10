use alloc::format;
use alloc::string::String;
use vespertine_abi::{AccessRights as R, HandleID};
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

pub fn export(volume: HandleID, view: &Namespace, path: &str, rights: R) -> Result<BindingSource, Error> {
    let source = if path == "/" { String::from("/Volumes/Root") } else { format!("/Volumes/Root{path}") };
    let grant = Owned::new(vsys::sys_export_subtree(volume, view.handle(), source.as_ptr(), source.len(), rights)?);
    Ok(BindingSource::Tree { grant, here: rights.directory_operations(), below: rights })
}

pub fn export_home(volume: HandleID, view: &Namespace, account: &Account, rights: R) -> Result<BindingSource, Error> {
    export(volume, view, &account.home, rights)
}
