use std::fs::File;
use std::io;
use std::os::vespertine::prelude::*;

use vconfig::drivers::{
    DeviceClass,
    DeviceMatch,
    parse_driver,
};
use vconfig::programs::{
    bundle_name,
    driver_path,
};
use vespertine_abi::{AccessRights, HandleID};
use vstd::fs::{read_dir, open_beneath};
use vstd::log::SystemLog;
use vstd::{
    Error,
    StdResult,
};

use crate::report_error;

pub struct Driver {
    pub name: String,
    pub bundle: String,
    pub class: DeviceClass,
    pub source: usize,
    matches: Vec<DeviceMatch>,
}

pub struct Installed {
    pub drivers: Vec<Driver>,
    /// some bundle didn't load, perhaps because it is still being written
    pub incomplete: bool,
}

impl Driver {
    fn load(source: usize, directory: HandleID, name: &str) -> StdResult<Self> {
        let path = format!("{name}.sys/driver.toml");
        let handle = open_beneath(directory, &path, AccessRights::READ, AccessRights::new())?;
        let file = File::from(unsafe { OwnedHandle::from_raw_handle(handle.into_id().0) });
        let definition =
            parse_driver(&io::read_to_string(file)?, &path).map_err(|error| Error::invalid_encoding(error.to_string()))?;
        Ok(Self { source, name: name.into(), bundle: driver_path(name), class: definition.class, matches: definition.matches })
    }

    pub fn supports(&self, vendor: u16, device: u16) -> bool { self.matches.contains(&DeviceMatch { vendor, device }) }
}

pub fn load_all(source: usize, directory: HandleID, listing: HandleID, log: &SystemLog) -> StdResult<Installed> {
    let mut names = Vec::new();
    for entry in read_dir(listing)? {
        if let Some(name) = bundle_name(&entry?.name) {
            names.push(String::from(name));
        }
    }
    names.sort();

    let mut installed = Installed { drivers: Vec::new(), incomplete: false };
    for name in names {
        match Driver::load(source, directory, &name) {
            Ok(driver) => installed.drivers.push(driver),
            Err(error) => {
                report_error(log, &format!("skipping driver {name}"), &error);
                installed.incomplete = true;
            },
        }
    }
    Ok(installed)
}
