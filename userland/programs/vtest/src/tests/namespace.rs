use alloc::format;

use vespertine_abi::AccessRights;
use vstd::{Namespace, NamespaceBinding, NamespaceSource};
use vstd::fs::{Dir, File, Path, resolve_from};
use vstd::{Error, ErrorKind};

pub fn namespace_create() -> Result<(), Error> {
    let executable = File::open(&Path::new("/Programs/vtest.app/bin/vtest"))?;
    let root = Dir::open(&Path::new("/"))?;

    let file_binding = |ceiling| NamespaceBinding {
        destination: "/Fixtures/vtest",
        source: NamespaceSource::Object(executable.handle()),
        ceiling,
    };

    let view = Namespace::create(&[
        file_binding(AccessRights::READ),
        NamespaceBinding {
            destination: "/Fixtures/metadata-only",
            source: NamespaceSource::Object(executable.handle()),
            ceiling: AccessRights::new(),
        },
        NamespaceBinding {
            destination: "/Fixtures/projects/nested/marker",
            source: NamespaceSource::Object(executable.handle()),
            ceiling: AccessRights::READ,
        },
    ]).map_err(|error| error.context("create namespace with file bindings"))?;

    expect_error(
        Namespace::create(&[file_binding(AccessRights::READ | AccessRights::WRITE)]),
        ErrorKind::AccessDenied,
        "write ceiling on a read-only handle",
    )?;

    expect_error(
        Namespace::create(&[NamespaceBinding {
            destination: "/Work",
            source: NamespaceSource::Tree { handle: root.handle(), descendant_ceiling: AccessRights::new() },
            ceiling: AccessRights::TRAVERSE | AccessRights::LIST,
        }]),
        ErrorKind::InvalidArgument,
        "directory handle used as a subtree grant",
    )?;

    expect_error(
        Namespace::create(&[
            file_binding(AccessRights::READ),
            file_binding(AccessRights::READ),
        ]),
        ErrorKind::InvalidArgument,
        "duplicate binding destination",
    )?;
    drop(executable);

    let resolve_file = |path| {
        resolve_from(
            &Path::new(path),
            view.handle(),
            root.handle(), // This foreign directory is unused for an absolute path.
            AccessRights::READ,
        ).map(File::from_handle)
    };

    drop(resolve_file("/Fixtures/vtest")
        .map_err(|error| error.context("resolve executable through private namespace"))?);

    expect_error(
        resolve_file("/Fixtures/metadata-only"),
        ErrorKind::AccessDenied,
        "read through a binding with an empty ceiling",
    )?;

    expect_error(
        resolve_file("/Programs/vtest.app/bin/vtest"),
        ErrorKind::NotFound,
        "original executable path in the private namespace",
    )?;

    let cwd = Dir::from_handle(resolve_from(
        &Path::new("/Fixtures/projects/nested"),
        view.handle(),
        root.handle(),
        AccessRights::TRAVERSE,
    )?);

    drop(File::from_handle(resolve_from(
        &Path::new("../../vtest"),
        view.handle(),
        cwd.handle(),
        AccessRights::READ,
    )?));

    let climbed_root = Dir::from_handle(resolve_from(
        &Path::new("../../../.."),
        view.handle(),
        cwd.handle(),
        AccessRights::TRAVERSE,
    )?);

    File::from_handle(resolve_from(
        &Path::new("Fixtures/vtest"),
        view.handle(),
        climbed_root.handle(),
        AccessRights::READ,
    )?);

    let other_view = Namespace::create(&[])?;
    expect_error(
        resolve_from(
            &Path::new("."),
            other_view.handle(),
            cwd.handle(),
            AccessRights::TRAVERSE,
        ).map(Dir::from_handle),
        ErrorKind::AccessDenied,
        "cwd from a different private namespace",
    )?;

    expect_error(
        resolve_from(
            &Path::new("."),
            view.handle(),
            root.handle(),
            AccessRights::TRAVERSE,
        ).map(Dir::from_handle),
        ErrorKind::AccessDenied,
        "another namespace's root used as a private cwd",
    )?;

    let private_root = Dir::from_handle(resolve_from(
        &Path::new("/"),
        view.handle(),
        root.handle(),
        AccessRights::LIST | AccessRights::TRAVERSE,
    )?);
    let mut entries = private_root.list()?;
    let first = entries.next().transpose()?;
    if first.as_ref().map(|entry| entry.name.as_str()) != Some("Fixtures")
        || entries.next().transpose()?.is_some()
    {
        return Err(Error::unknown("private root should contain only Fixtures".into()));
    }

    // A directory reached through direct lookup still belongs to this view.
    let fixtures = private_root.subdir("Fixtures")?;
    let direct_cwd_file = File::from_handle(resolve_from(
        &Path::new("vtest"),
        view.handle(),
        fixtures.handle(),
        AccessRights::READ,
    )?);

    drop((private_root, fixtures, climbed_root, cwd, view));

    let mut magic = [0; 4];
    if direct_cwd_file.read_at(&mut magic, 0)? != magic.len() || magic != *b"\x7fELF" {
        return Err(Error::unknown("bound file did not contain ELF magic".into()));
    }
    Ok(())
}

fn expect_error<T>(result: Result<T, Error>, expected: ErrorKind, case: &str) -> Result<(), Error> {
    match result {
        Err(error) if error.kind == expected => Ok(()),
        Err(error) => Err(Error::unknown(format!(
            "{case} returned {:?}, expected {expected:?}",
            error.kind,
        ))),
        Ok(_) => Err(Error::unknown(format!("{case} unexpectedly succeeded"))),
    }
}

