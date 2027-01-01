//! `fs`: files outside the project, and writes that publish a whole file.

use crate::wit_host::*;

impl fs::HostWriteSession for StoreData {
    fn copy_range(&mut self, handle: Resource<WriteSessionRes>, offset: u64, length: u64) -> Fallible<()> {
        self.lookup(|this| {
            let check = this.write_check();
            this.write_step(handle, |s| s.copy_range(offset, length, check))
        })
    }

    fn append(&mut self, handle: Resource<WriteSessionRes>, data: Vec<u8>) -> Fallible<()> {
        self.lookup(|this| {
            let check = this.write_check();
            this.write_step(handle, |s| {
                check()?;
                s.append(&data)
            })
        })
    }

    fn drop(&mut self, handle: Resource<WriteSessionRes>) -> wasmtime::Result<()> {
        self.table.delete(handle)?;
        Ok(())
    }
}

impl fs::Host for StoreData {
    fn source_version_of(&mut self, path: String) -> Fallible<fs::SourceVersion> {
        Ok(self.lookup(|this| {
            this.host.require_api("fs.source-version-of", 28).map_err(to_wit)?;
            let version = crate::write_session::source_version(&this.granted_file(&path)?).map_err(to_wit)?;
            Ok(fs::SourceVersion { size: version.size, revision: version.revision })
        }))
    }

    fn begin_write(&mut self, source: String, expected: String, target: String) -> Fallible<Resource<WriteSessionRes>> {
        let result = self.lookup(|this| {
            this.host.require_api("fs.begin-write", 28).map_err(to_wit)?;
            let check = this.write_check();
            check().map_err(to_wit)?;
            if this.table.iter_mut().filter(|(_, v)| v.is::<WriteSessionRes>()).count() >= 8 {
                return Err(wit::Error::Invalid("at most eight write sessions per plugin".into()));
            }
            let input = this.granted_file(&source)?;
            let output = this.writable_file(&target)?;
            this.host.check_file_write(&output).map_err(to_wit)?;
            let session = crate::write_session::Session::begin(&input, &expected, &output).map_err(to_wit)?;
            if let Some(choice) = this.save_choice.take_if(|c| c.applies(&target, &output)) {
                choice.validate(&session).map_err(to_wit)?;
            }
            check().map_err(to_wit)?;
            Ok(WriteSessionRes { source, target, session: Some(session) })
        });
        match result {
            Ok(resource) => Ok(Ok(self.table.push(resource)?)),
            Err(e) => Ok(Err(e)),
        }
    }

    fn commit(&mut self, handle: Resource<WriteSessionRes>) -> Fallible<()> {
        let WriteSessionRes { source, target, session } = self.table.delete(handle)?;
        let Some(session) = session else {
            return Ok(Err(wit::Error::Invalid("write session already failed".into())));
        };
        Ok(self.lookup(|this| {
            let result = session.commit(this.write_check(), |input, output| {
                if this.granted_file(&source).map_err(|_| HostError::Stale)? != input
                    || this.writable_file(&target).map_err(|_| HostError::Stale)? != output
                {
                    return Err(HostError::Stale);
                }
                this.host.check_file_write(output)
            });
            // The guest may exit or ignore the error. Recovery locations must still reach the user.
            let notice = match &result {
                Ok(Some(message)) => Some((NotificationLevel::Warning, message)),
                Err(HostError::Failed(message)) => Some((NotificationLevel::Error, message)),
                _ => None,
            };
            if let Some((level, message)) = notice {
                let _ = this.host.notify(this.client(), level, "File save".into(), message.clone(), Vec::new());
            }
            result.map(drop).map_err(to_wit)
        }))
    }

    fn plugin_dir(&mut self) -> Fallible<String> {
        Ok(self.lookup(|this| this.host.plugin_dir()).map(|dir| to_ipc(&dir)).map_err(to_wit))
    }

    fn read_file(&mut self, path: String) -> Fallible<String> {
        Ok(self.lookup(|this| {
            let real = this.granted_file(&path)?;
            this.host.read_text_file(&real, sandbox::MAX_READ_BYTES as usize).map_err(to_wit)
        }))
    }

    fn read_bytes(&mut self, path: String) -> Fallible<Vec<u8>> {
        use std::io::Read;
        Ok(self.lookup(|this| {
            let real = this.granted_file(&path)?;
            let max = sandbox::MAX_READ_BYTES;
            let read = std::fs::File::open(&real).and_then(|file| {
                let mut bytes = Vec::new();
                // One byte over: a file that grew past the limit is refused, not truncated.
                file.take(max + 1).read_to_end(&mut bytes).map(|_| bytes)
            });
            match read {
                Ok(bytes) if bytes.len() as u64 > max => {
                    Err(wit::Error::Invalid(format!("{path}: larger than {} MiB", max >> 20)))
                }
                Ok(bytes) => Ok(bytes),
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                    Err(wit::Error::NotFound(format!("{path}: no such file")))
                }
                Err(e) => Err(wit::Error::Failed(format!("{path}: {e}"))),
            }
        }))
    }

    fn stat(&mut self, path: String) -> Fallible<workspace::FileStat> {
        Ok(self.lookup(|this| this.granted_file(&path).and_then(|real| file_stat(&real, &path))))
    }

    fn read_range(&mut self, path: String, offset: u64, max: u32) -> Fallible<fs::ByteRange> {
        use std::io::{Error, ErrorKind, Read, Seek, SeekFrom};

        Ok(self.lookup(|this| {
            let real = this.granted_file(&path)?;
            let read = std::fs::metadata(&real).and_then(|meta| {
                if !meta.is_file() {
                    return Err(Error::new(ErrorKind::InvalidInput, "not a file"));
                }
                let mut file = std::fs::File::open(real)?;
                let size = file.metadata()?.len();
                let offset = offset.min(size);
                let len = u64::from(max).min(sandbox::MAX_READ_BYTES).min(size - offset);
                file.seek(SeekFrom::Start(offset))?;
                let mut data = Vec::with_capacity(len as usize);
                file.take(len).read_to_end(&mut data)?;
                Ok(fs::ByteRange { offset, data, size })
            });
            read.map_err(|e| match e.kind() {
                ErrorKind::InvalidInput => wit::Error::Invalid(format!("{path}: {e}")),
                ErrorKind::NotFound => wit::Error::NotFound(format!("{path}: no such file")),
                _ => wit::Error::Failed(format!("{path}: {e}")),
            })
        }))
    }

    fn read_dir(&mut self, path: String) -> Fallible<Vec<fs::DirEntry>> {
        let real = match self.granted_file(&path) {
            Ok(real) => real,
            Err(e) => return Ok(Err(e)),
        };
        let read = match std::fs::read_dir(&real) {
            Ok(read) => read,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                return Ok(Err(wit::Error::NotFound(format!("{path}: no such directory"))));
            }
            Err(_) if real.is_file() => return Ok(Err(wit::Error::Invalid(format!("{path}: not a directory")))),
            Err(e) => return Ok(Err(wit::Error::Failed(format!("{path}: {e}")))),
        };
        let mut entries: Vec<fs::DirEntry> = read
            .flatten()
            .take(sandbox::MAX_LIST_ENTRIES)
            .map(|e| fs::DirEntry {
                name: e.file_name().to_string_lossy().into_owned(),
                kind: e.file_type().map_or(workspace::FileKind::Other, file_kind),
            })
            .collect();
        // Sorted, so what a plugin picks doesn't depend on the disk's order.
        entries.sort_by(|a, b| a.name.cmp(&b.name));
        Ok(Ok(entries))
    }

    fn write_file(&mut self, path: String, text: String) -> Fallible<()> {
        if text.len() > sandbox::MAX_WRITE_BYTES {
            return Ok(Err(too_much_to_write(&path)));
        }
        Ok(self.writable_file(&path).and_then(|real| self.host.write_text_file(&real, &text).map_err(to_wit)))
    }

    fn write_bytes(&mut self, path: String, bytes: Vec<u8>) -> Fallible<()> {
        if bytes.len() > sandbox::MAX_WRITE_BYTES {
            return Ok(Err(too_much_to_write(&path)));
        }
        Ok(self.writable_file(&path).and_then(|real| self.host.write_bytes_file(&real, &bytes).map_err(to_wit)))
    }
}

pub(crate) fn too_much_to_write(path: &str) -> wit::Error {
    wit::Error::Invalid(format!("{path}: more than {} MiB to write", sandbox::MAX_WRITE_BYTES >> 20))
}
