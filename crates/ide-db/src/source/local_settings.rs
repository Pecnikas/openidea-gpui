use ide_core::IdeResult;
use std::path::Path;

pub(crate) fn persist_local(path: &Path, data: &[u8]) -> IdeResult<()> {
    let dir = path.parent().expect("registry paths have a parent");
    std::fs::create_dir_all(dir)?;
    ide_core::atomic_file::write_atomic_private(path, data)?;
    Ok(())
}
