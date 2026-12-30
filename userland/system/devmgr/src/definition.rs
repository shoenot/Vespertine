use std::fs;

use vconfig::drivers::{
    DeviceClass,
    DeviceMatch,
    parse_driver,
};
use vconfig::programs::{
    bundle_name,
    driver_path,
};
use vespertine_abi::HandleID;
use vstd::fs::read_dir;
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
    matches: Vec<DeviceMatch>,
}

pub struct Installed {
    pub drivers: Vec<Driver>,
    /// some bundle didn't load, perhaps because it is still being written
    pub incomplete: bool,
}

impl Driver {
    fn load(name: &str) -> StdResult<Self> {
        let bundle = driver_path(name);
        let path = format!("{bundle}/driver.toml");
        let definition =
            parse_driver(&fs::read_to_string(&path)?, &path).map_err(|error| Error::invalid_encoding(error.to_string()))?;
        Ok(Self { name: name.into(), bundle, class: definition.class, matches: definition.matches })
    }

    pub fn supports(&self, vendor: u16, device: u16) -> bool { self.matches.contains(&DeviceMatch { vendor, device }) }
}

pub fn load_all(directory: HandleID, log: &SystemLog) -> StdResult<Installed> {
    let mut names = Vec::new();
    for entry in read_dir(directory)? {
        if let Some(name) = bundle_name(&entry?.name) {
            names.push(String::from(name));
        }
    }
    names.sort();

    let mut installed = Installed { drivers: Vec::new(), incomplete: false };
    for name in names {
        match Driver::load(&name) {
            Ok(driver) => installed.drivers.push(driver),
            Err(error) => {
                report_error(log, &format!("skipping driver {name}"), &error);
                installed.incomplete = true;
            },
        }
    }
    Ok(installed)
}
