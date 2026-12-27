use std::fs::{
    self, Dir, File, OpenOptions, TryLockError,
};
use std::io::{
    self,
    BufRead,
    BufReader,
    ErrorKind,
    Read,
    Seek,
    SeekFrom,
    Write,
};
use std::path::Path;
use std::time::{
    Duration,
    UNIX_EPOCH,
};

use std::os::vespertine::prelude::*;
use vespertine_abi::AccessRights;

use vstd::Error;

/// works in a directory below the current one, and removes it again
pub fn files_test() -> Result<(), Error> {
    let root = Path::new(".vtest-files");
    if root.exists() {
        fs::remove_dir_all(root)?;
    }
    fs::create_dir(root)?;

    contents(&root.join("a.txt"))?;
    cursors(&root.join("b.txt"))?;
    errors(root)?;
    metadata(&root.join("c.txt"))?;
    native(&root.join("a.txt"))?;
    directories(root)?;
    open_directories(root)?;
    links(root)?;
    symlinks(root)?;
    working_directory(root)?;
    locks(&root.join("lock"))?;
    crowded(root)?;
    sharing(root)?;

    fs::remove_dir_all(root)?;
    assert!(!root.exists());
    Ok(())
}

fn kind<T>(result: io::Result<T>) -> ErrorKind {
    result.err().expect("should have failed").kind()
}

fn contents(path: &Path) -> io::Result<()> {
    fs::write(path, "first\nsecond\n")?;
    assert_eq!(fs::read_to_string(path)?, "first\nsecond\n");

    OpenOptions::new().append(true).open(path)?.write_all(b"third\n")?;
    let lines: Vec<_> = BufReader::new(File::open(path)?).lines().collect::<Result<_, _>>()?;
    assert_eq!(lines, ["first", "second", "third"]);

    // shorter than before, so leftovers would show
    fs::write(path, "new")?;
    assert_eq!(fs::read(path)?, b"new");

    // several pages, to go through more than one read
    let big: Vec<u8> = (0..100_000u32).map(|i| i as u8).collect();
    fs::write(path, &big)?;
    assert!(fs::read(path)? == big);
    Ok(())
}

fn cursors(path: &Path) -> io::Result<()> {
    let mut file = OpenOptions::new().read(true).write(true).create_new(true).open(path)?;
    file.write_all(b"0123456789")?;
    file.seek(SeekFrom::Start(2))?;

    let mut clone = file.try_clone()?;
    let mut two = [0; 2];
    clone.read_exact(&mut two)?;
    assert_eq!(&two, b"23");
    assert_eq!(file.stream_position()?, 4, "clones share a cursor");

    assert_eq!(file.seek(SeekFrom::End(-3))?, 7);
    file.set_len(5)?;
    assert_eq!(file.read(&mut two)?, 0, "past the new end");
    file.sync_all()?;
    assert_eq!(fs::read(path)?, b"01234");
    Ok(())
}

fn errors(root: &Path) -> io::Result<()> {
    let (taken, missing) = (root.join("a.txt"), root.join("missing"));
    assert_eq!(kind(File::open(&missing)), ErrorKind::NotFound);
    assert_eq!(kind(File::open("")), ErrorKind::NotFound);
    assert_eq!(kind(File::create_new(&taken)), ErrorKind::AlreadyExists);
    assert_eq!(kind(fs::create_dir(&taken)), ErrorKind::AlreadyExists);
    assert_eq!(kind(File::create(root)), ErrorKind::IsADirectory);
    assert_eq!(kind(fs::read_dir(&taken)), ErrorKind::NotADirectory);
    assert_eq!(kind(OpenOptions::new().read(true).truncate(true).open(&taken)), ErrorKind::InvalidInput);

    fs::create_dir_all(root.join("full/inner"))?;
    fs::create_dir_all(root.join("full/inner"))?;
    assert_eq!(kind(fs::remove_dir(root.join("full"))), ErrorKind::DirectoryNotEmpty);
    Ok(())
}

fn metadata(path: &Path) -> io::Result<()> {
    fs::write(path, "12345")?;
    let time = UNIX_EPOCH + Duration::from_secs(1_000_000_000);
    File::options().write(true).open(path)?.set_modified(time)?;

    let metadata = fs::metadata(path)?;
    assert!(metadata.is_file() && metadata.len() == 5);
    assert_eq!(metadata.modified()?, time);

    let mut permissions = metadata.permissions();
    assert!(!permissions.readonly());
    permissions.set_readonly(true);
    fs::set_permissions(path, permissions)?;
    assert!(fs::metadata(path)?.permissions().readonly());
    Ok(())
}

fn directories(root: &Path) -> io::Result<()> {
    let mut names = Vec::new();
    for entry in fs::read_dir(root)? {
        let entry = entry?;
        assert_eq!(entry.file_type()?, entry.metadata()?.file_type());
        names.push(entry.file_name().into_string().unwrap());
    }
    names.sort();
    assert_eq!(names, ["a.txt", "b.txt", "c.txt", "full"]);

    fs::rename(root.join("b.txt"), root.join("full/moved.txt"))?;
    assert_eq!(fs::copy(root.join("full/moved.txt"), root.join("copy.txt"))?, 5);
    assert_eq!(fs::read(root.join("copy.txt"))?, b"01234");

    let real = std::env::current_dir()?.join(root);
    assert_eq!(fs::canonicalize(root)?, real);
    assert_eq!(fs::canonicalize(root.join("full/../copy.txt"))?, real.join("copy.txt"));
    assert_eq!(fs::canonicalize(root.join("full/inner/.."))?, real.join("full"));
    Ok(())
}

fn native(path: &Path) -> io::Result<()> {
    fs::write(path, "0123456789")?;
    let mut file = File::options().read(true).append(true).open(path)?;
    file.write_all_at(b"ab", 2)?;
    let mut four = [0; 4];
    file.read_exact_at(&mut four, 1)?;
    assert_eq!(&four, b"1ab4");
    assert_eq!(file.stream_position()?, 0, "positioned access leaves the cursor alone");
    file.write_all(b"!")?;
    assert_eq!(fs::read(path)?, b"01ab456789!");

    // only the rights that were asked for, and the clone gets no more
    let exact = File::options().access_rights(AccessRights::READ.bits()).optional_rights(0).open(path)?;
    assert_eq!(kind(exact.write_at(b"x", 0)), ErrorKind::PermissionDenied);
    assert_eq!(kind(exact.try_clone()?.write_at(b"x", 0)), ErrorKind::PermissionDenied);

    let narrowed = File::from(file.as_handle().try_clone_with_rights(AccessRights::READ.bits(), 0)?);
    assert_eq!(kind(narrowed.write_at(b"x", 0)), ErrorKind::PermissionDenied);
    narrowed.read_exact_at(&mut four, 0)?;
    assert_eq!(&four, b"01ab");

    // SAFETY: into_raw_handle gave up ownership
    let raw = unsafe { File::from_raw_handle(file.into_raw_handle()) };
    assert_eq!(raw.metadata()?.len(), 11);
    Ok(())
}

fn open_directories(root: &Path) -> io::Result<()> {
    let (held, moved) = (root.join("held"), root.join("moved"));
    fs::create_dir_all(held.join("inner"))?;
    let dir = Dir::open(&held)?;
    dir.open_file_with("a", File::options().write(true).create_new(true))?.write_all(b"a")?;
    dir.rename("a", &dir.open_dir("inner")?, "b")?;
    assert_eq!(fs::read(held.join("inner/b"))?, b"a");
    let entry = dir.read_dir()?.next().unwrap()?;
    assert!(entry.path() == held.join("inner") && entry.metadata()?.is_dir());

    // whatever takes the directory's place must not be touched through it
    fs::rename(&held, &moved)?;
    fs::create_dir(&held)?;
    fs::write(held.join("keep"), "")?;
    assert_eq!(kind(dir.remove_file("keep")), ErrorKind::NotFound);
    assert!(held.join("keep").exists());
    Ok(())
}

fn links(root: &Path) -> io::Result<()> {
    let (first, second, taken) = (root.join("first"), root.join("second"), root.join("taken"));
    fs::write(&first, "shared")?;
    fs::write(&taken, "taken")?;

    fs::hard_link(&first, &second)?;
    assert_eq!(kind(fs::hard_link(&first, &taken)), ErrorKind::AlreadyExists);
    assert_eq!(fs::metadata(&first)?.links(), 2);
    assert_eq!(fs::metadata(&first)?.inode(), fs::metadata(&second)?.inode());

    fs::write(&second, "changed")?;
    fs::remove_file(&first)?;
    assert_eq!(fs::read(&second)?, b"changed");
    assert_eq!(fs::metadata(&second)?.links(), 1);

    assert_eq!(kind(fs::rename_noreplace(&second, &taken)), ErrorKind::AlreadyExists);
    assert_eq!(fs::read(&taken)?, b"taken");
    fs::rename_noreplace(&second, &first)?;
    assert!(first.exists() && !second.exists());
    Ok(())
}

fn symlinks(root: &Path) -> io::Result<()> {
    use std::os::vespertine::fs::symlink;
    use vstd::launcher::{Access, designate, grant};

    let dir = root.join("real");
    let alias = root.join("alias");
    let link = root.join("link");
    fs::create_dir(&dir)?;
    fs::write(dir.join("file"), "keep")?;
    symlink("real", &alias)?;
    symlink("alias/file", &link)?;
    assert_eq!(fs::read_link(&link)?, Path::new("alias/file"));
    assert_eq!(fs::read(&link)?, b"keep");
    assert_eq!(fs::canonicalize(&link)?, fs::canonicalize(dir.join("file"))?);
    assert!(fs::symlink_metadata(&link)?.is_symlink());
    assert!(fs::metadata(&link)?.is_file());
    assert_eq!(kind(File::create_new(&link)), ErrorKind::AlreadyExists);
    let time = UNIX_EPOCH + Duration::from_secs(1_000_000_000);
    fs::set_times_nofollow(&link, fs::FileTimes::new().set_modified(time))?;
    assert_eq!(fs::symlink_metadata(&link)?.modified()?, time);
    assert_ne!(fs::metadata(&link)?.modified()?, time);
    let entry = fs::read_dir(root)?.find(|entry| entry.as_ref().is_ok_and(|e| e.path() == link)).unwrap()?;
    assert!(entry.file_type()?.is_symlink() && entry.metadata()?.is_symlink());

    let target = "./".repeat(40) + "created-target";
    let dangling = root.join("dangling");
    symlink(&target, &dangling)?;
    assert_eq!(fs::read_link(&dangling)?, Path::new(&target));
    assert_eq!(kind(File::open(&dangling)), ErrorKind::NotFound);
    assert_eq!(kind(File::create_new(&dangling)), ErrorKind::AlreadyExists);

    let (ns, cwd) = (vstd::env::root(), vstd::env::cwd());
    for path in [link.clone(), alias.join("file"), alias.join("new"), dangling.clone()] {
        let name = path.to_str().unwrap();
        assert!(designate(&[name.to_owned()], ns, cwd).is_empty());
        assert!(grant(name, Access::Write, ns, cwd).is_err());
    }
    fs::write(&dangling, "created")?;
    assert_eq!(fs::read(root.join("created-target"))?, b"created");
    assert!(fs::symlink_metadata(&dangling)?.is_symlink());
    fs::rename(&dangling, &link)?;
    assert_eq!(fs::read_link(&link)?, Path::new(&target));
    fs::remove_file(&link)?;
    symlink(fs::canonicalize(&dir)?, &link)?;
    assert_eq!(fs::read(link.join("file"))?, b"keep");
    fs::remove_dir_all(&link)?;
    assert_eq!(fs::read(dir.join("file"))?, b"keep");
    symlink("../../../../../../System", &link)?;
    assert_eq!(kind(fs::metadata(&link)), ErrorKind::CrossesDevices);
    fs::remove_file(&link)?;
    symlink("/System", &link)?;
    assert_eq!(kind(fs::metadata(&link)), ErrorKind::CrossesDevices);
    fs::remove_file(&link)?;
    symlink("link", &link)?;
    assert!(File::open(&link).is_err());
    Ok(())
}

fn working_directory(root: &Path) -> io::Result<()> {
    let before = std::env::current_dir()?;
    let inside = before.join(root).join("work");
    fs::create_dir(&inside)?;

    assert_eq!(kind(std::env::set_current_dir(root.join("missing"))), ErrorKind::NotFound);
    assert_eq!(kind(std::env::set_current_dir(root.join("taken"))), ErrorKind::NotADirectory);
    std::env::set_current_dir(&inside)?;
    assert_eq!(std::env::current_dir()?, inside);
    fs::write("here", "x")?;
    // vstd resolves from the same directory
    let resolved = vstd::fs::resolve("here", AccessRights::READ);

    std::env::set_current_dir(&before)?;
    assert!(resolved.is_ok_and(|handle| vsys::sys_close(handle).is_ok()));
    assert_eq!(fs::read(inside.join("here"))?, b"x");
    Ok(())
}

fn locks(path: &Path) -> io::Result<()> {
    let first = File::create(path)?;
    let second = File::open(path)?;

    first.lock_shared()?;
    second.lock_shared()?;
    // a failed conversion keeps the shared lock
    assert!(matches!(first.try_lock(), Err(TryLockError::WouldBlock)));
    second.unlock()?;
    first.lock()?;
    assert!(matches!(second.try_lock_shared(), Err(TryLockError::WouldBlock)));

    // a clone is the same open file, so the lock lasts until both are gone
    let clone = first.try_clone()?;
    drop(first);
    let waiter = std::thread::spawn(move || second.lock().map(|()| second));
    std::thread::sleep(Duration::from_millis(50));
    assert!(!waiter.is_finished());
    drop(clone);
    let second = waiter.join().expect("the waiter panicked")?;
    assert!(matches!(File::open(path)?.try_lock_shared(), Err(TryLockError::WouldBlock)));
    drop(second);
    File::open(path)?.try_lock()?;
    Ok(())
}

fn crowded(root: &Path) -> io::Result<()> {
    let dir = root.join("crowded");
    fs::create_dir(&dir)?;
    for i in 0..300 {
        fs::write(dir.join(format!("{i:03}")), "")?;
    }

    // changes here and elsewhere on the disk neither end the listing nor make it skip anything
    let mut entries = fs::read_dir(&dir)?;
    fs::remove_file(entries.next().unwrap()?.path())?;
    fs::write(root.join("elsewhere"), "")?;
    assert_eq!(entries.collect::<io::Result<Vec<_>>>()?.len(), 299);

    fs::remove_dir_all(&dir)?;
    assert!(!dir.exists());
    Ok(())
}

fn sharing(root: &Path) -> io::Result<()> {
    let path = root.join("shared");
    let file = File::create(&path)?;
    let mut writers = Vec::new();
    for byte in [b'a', b'b'] {
        let mut clone = file.try_clone()?;
        writers.push(std::thread::spawn(move || (0..500).try_for_each(|_| clone.write_all(&[byte; 16]))));
    }
    for writer in writers {
        writer.join().expect("a writer panicked")?;
    }
    let written = fs::read(&path)?;
    assert_eq!(written.len(), 2 * 500 * 16, "no write landed on another");
    assert!(written.chunks(16).all(|chunk| chunk.iter().all(|byte| *byte == chunk[0])));

    File::open(root)?.sync_all()?;
    fs::remove_file(&path)?;
    file.sync_all()?;
    Ok(())
}
