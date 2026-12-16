//! Request the local Windows Recycle Bin through the shell. There is no
//! direct delete path. Reject non-recycle requests and recheck the exact
//! shell item in the operation callback, immediately before the transfer.
use super::Item;
use crate::files::invalid;
use std::fs::File;
use std::io;
use std::os::windows::fs::MetadataExt;
use std::path::{Component, Path, PathBuf, Prefix};
use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
};
use windows::Win32::{
    Foundation::E_ABORT,
    Storage::FileSystem::{
        FILE_ATTRIBUTE_OFFLINE, FILE_ATTRIBUTE_READONLY, FILE_ATTRIBUTE_SYSTEM, GetDriveTypeW,
    },
    System::Com::{
        CLSCTX_INPROC_SERVER, COINIT_APARTMENTTHREADED, CoCreateInstance, CoInitializeEx,
        CoTaskMemFree, CoUninitialize,
    },
    UI::Shell::*,
};
use windows::core::{HRESULT, HSTRING, PCWSTR, Ref, Result as WinResult, implement};

pub(super) fn protected(path: &Path) -> bool {
    let mut components = path.components();
    let Some(Component::Prefix(prefix)) = components.next() else {
        return true;
    };
    if !matches!(prefix.kind(), Prefix::VerbatimDisk(_) | Prefix::Disk(_)) {
        return true;
    }
    if !matches!(components.next(), Some(Component::RootDir)) {
        return true;
    }
    let Some(Component::Normal(first)) = components.next() else {
        return true;
    };
    let first = first.to_string_lossy();
    if [
        "Windows",
        "Program Files",
        "Program Files (x86)",
        "ProgramData",
        "Recovery",
        "Boot",
        "EFI",
        "WindowsApps",
        "MSOCache",
    ]
    .iter()
    .any(|v| first.eq_ignore_ascii_case(v))
    {
        return true;
    }
    let mut depth = 0;
    for part in components {
        let Component::Normal(s) = part else {
            return true;
        };
        let s = s.to_string_lossy();
        if s.ends_with([' ', '.']) || s.contains(':') {
            return true;
        }
        depth += 1;
    }
    depth == 0
}

pub(super) fn eligible(path: &Path, file: &File) -> io::Result<()> {
    let flags = file.metadata()?.file_attributes();
    if flags & (FILE_ATTRIBUTE_SYSTEM.0 | FILE_ATTRIBUTE_READONLY.0 | FILE_ATTRIBUTE_OFFLINE.0) != 0
    {
        return Err(invalid("System, read-only or offline file"));
    }
    let Some(Component::Prefix(prefix)) = path.components().next() else {
        return Err(invalid("Missing drive"));
    };
    let (Prefix::VerbatimDisk(letter) | Prefix::Disk(letter)) = prefix.kind() else {
        return Err(invalid("Choose a local fixed drive"));
    };
    let root = HSTRING::from(format!("{}:\\", char::from(letter)));
    // SAFETY: root is a complete, NUL-terminated local drive root.
    if unsafe { GetDriveTypeW(&root) } != 3 {
        return Err(invalid("Recycle Bin requires a local fixed drive"));
    }
    Ok(())
}

struct Apartment;
impl Drop for Apartment {
    fn drop(&mut self) {
        // SAFETY: constructed once for each successful STA initialization.
        unsafe { CoUninitialize() };
    }
}

fn shell_path(item: Ref<IShellItem>) -> WinResult<PathBuf> {
    let item = item.ok()?;
    // SAFETY: item is borrowed for the duration of the callback. The Shell
    // returns a NUL-terminated task allocation, copied and freed exactly once.
    unsafe {
        let name = item.GetDisplayName(SIGDN_FILESYSPATH)?;
        if name.is_null() {
            return Err(E_ABORT.into());
        }
        let path = name.to_string().map(PathBuf::from);
        CoTaskMemFree(Some(name.0.cast()));
        path.map_err(|_| E_ABORT.into())
    }
}

#[implement(IFileOperationProgressSink)]
struct RecycleGuard {
    target: Item,
    recycled: Arc<AtomicBool>,
}

impl IFileOperationProgressSink_Impl for RecycleGuard_Impl {
    fn PreDeleteItem(&self, flags: u32, item: Ref<IShellItem>) -> WinResult<()> {
        let same = shell_path(item)?.canonicalize().ok().as_ref() == Some(&self.target.path);
        let verified = self.target.verify().is_ok();
        if flags & TSF_DELETE_RECYCLE_IF_POSSIBLE.0 as u32 == 0 || !same || !verified {
            return Err(E_ABORT.into());
        }
        Ok(())
    }
    fn PostDeleteItem(
        &self,
        _: u32,
        _: Ref<IShellItem>,
        hr: HRESULT,
        new: Ref<IShellItem>,
    ) -> WinResult<()> {
        #[cfg(test)]
        if hr.is_ok() {
            tests::RECOVER.with(|slot| slot.replace(new.as_ref().cloned()));
        }
        self.recycled
            .store(hr.is_ok() && new.is_some(), Ordering::Release);
        Ok(())
    }
    fn StartOperations(&self) -> WinResult<()> {
        Ok(())
    }
    fn FinishOperations(&self, _: HRESULT) -> WinResult<()> {
        Ok(())
    }
    fn UpdateProgress(&self, _: u32, _: u32) -> WinResult<()> {
        Ok(())
    }
    fn ResetTimer(&self) -> WinResult<()> {
        Ok(())
    }
    fn PauseTimer(&self) -> WinResult<()> {
        Ok(())
    }
    fn ResumeTimer(&self) -> WinResult<()> {
        Ok(())
    }
    fn PreRenameItem(&self, _: u32, _: Ref<IShellItem>, _: &PCWSTR) -> WinResult<()> {
        Err(E_ABORT.into())
    }
    fn PostRenameItem(
        &self,
        _: u32,
        _: Ref<IShellItem>,
        _: &PCWSTR,
        _: HRESULT,
        _: Ref<IShellItem>,
    ) -> WinResult<()> {
        Ok(())
    }
    fn PreMoveItem(
        &self,
        _: u32,
        _: Ref<IShellItem>,
        _: Ref<IShellItem>,
        _: &PCWSTR,
    ) -> WinResult<()> {
        Err(E_ABORT.into())
    }
    fn PostMoveItem(
        &self,
        _: u32,
        _: Ref<IShellItem>,
        _: Ref<IShellItem>,
        _: &PCWSTR,
        _: HRESULT,
        _: Ref<IShellItem>,
    ) -> WinResult<()> {
        Ok(())
    }
    fn PreCopyItem(
        &self,
        _: u32,
        _: Ref<IShellItem>,
        _: Ref<IShellItem>,
        _: &PCWSTR,
    ) -> WinResult<()> {
        Err(E_ABORT.into())
    }
    fn PostCopyItem(
        &self,
        _: u32,
        _: Ref<IShellItem>,
        _: Ref<IShellItem>,
        _: &PCWSTR,
        _: HRESULT,
        _: Ref<IShellItem>,
    ) -> WinResult<()> {
        Ok(())
    }
    fn PreNewItem(&self, _: u32, _: Ref<IShellItem>, _: &PCWSTR) -> WinResult<()> {
        Err(E_ABORT.into())
    }
    fn PostNewItem(
        &self,
        _: u32,
        _: Ref<IShellItem>,
        _: &PCWSTR,
        _: &PCWSTR,
        _: u32,
        _: HRESULT,
        _: Ref<IShellItem>,
    ) -> WinResult<()> {
        Ok(())
    }
}

pub(super) fn recycle(item: &Item, _file: &File) -> io::Result<()> {
    let path = item
        .path
        .to_str()
        .ok_or_else(|| invalid("Filename needs manual review"))?;
    let path = HSTRING::from(path.strip_prefix(r"\\?\").unwrap_or(path));
    let recycled = Arc::<AtomicBool>::default();
    // SAFETY: The worker initializes COM on this thread. The shell and the
    // callback are released before uninitialization. No COM pointer escapes.
    unsafe {
        CoInitializeEx(None, COINIT_APARTMENTTHREADED).ok()?;
        let _apartment = Apartment;
        let op: IFileOperation = CoCreateInstance(&FileOperation, None, CLSCTX_INPROC_SERVER)?;
        op.SetOperationFlags(
            FOFX_RECYCLEONDELETE
                | FOF_ALLOWUNDO
                | FOF_WANTNUKEWARNING
                | FOF_NORECURSION
                | FOF_SILENT
                | FOF_NOERRORUI
                | FOF_NOCONFIRMATION
                | FOFX_EARLYFAILURE
                | FOFX_NOCOPYHOOKS,
        )?;
        let shell: IShellItem = SHCreateItemFromParsingName(&path, None)?;
        let sink: IFileOperationProgressSink = RecycleGuard {
            target: item.clone(),
            recycled: recycled.clone(),
        }
        .into();
        op.DeleteItem(&shell, &sink)?;
        op.PerformOperations()?;
        if op.GetAnyOperationsAborted()?.as_bool() || !recycled.load(Ordering::Acquire) {
            return Err(io::Error::other(
                "Recycle Bin did not confirm the operation. Check the original path.",
            ));
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    thread_local! {
        pub(super) static RECOVER: std::cell::RefCell<Option<IShellItem>> = const { std::cell::RefCell::new(None) };
    }

    #[test]
    #[ignore = "moves one temporary test fixture through the real Windows Recycle Bin"]
    fn recycle_then_restore_disposable_fixture() -> io::Result<()> {
        use crate::{
            disk::{Metric, Options, scan},
            job::Control,
        };
        let dir = tempfile::Builder::new()
            .prefix("piro-recycle-")
            .tempdir_in(std::env::current_dir()?.join("target"))?;
        let fixture = dir.path().join("disposable fixture.txt");
        std::fs::write(&fixture, b"piro test file")?;
        let ctl = Control::default();
        let tree = scan(dir.path(), Options::default(), &ctl)?;
        let plan = tree.plan(&tree.largest(Metric::Logical, 1), &ctl)?;
        let confirm = plan.token().to_owned();
        // SAFETY: Keep the calling STA alive across the operation and the
        // immediate restore. Only the test callback's exact item is moved.
        unsafe {
            CoInitializeEx(None, COINIT_APARTMENTTHREADED).ok()?;
            let _apartment = Apartment;
            let result = plan.recycle(&confirm)?;
            let recovered = RECOVER.with(|slot| slot.take());
            assert_eq!(result.moved, 1, "{result:?}");
            assert!(!fixture.exists());
            let recovered = recovered.ok_or_else(|| io::Error::other("No recovery object"))?;
            let target = HSTRING::from(dir.path().as_os_str());
            let folder: IShellItem = SHCreateItemFromParsingName(&target, None)?;
            let op: IFileOperation = CoCreateInstance(&FileOperation, None, CLSCTX_INPROC_SERVER)?;
            op.SetOperationFlags(
                FOF_NOERRORUI | FOF_SILENT | FOFX_EARLYFAILURE | FOFX_NOCOPYHOOKS,
            )?;
            op.MoveItem(
                &recovered,
                &folder,
                &HSTRING::from("disposable fixture.txt"),
                None,
            )?;
            op.PerformOperations()?;
            assert!(!op.GetAnyOperationsAborted()?.as_bool());
        }
        assert_eq!(std::fs::read(&fixture)?, b"piro test file");
        Ok(())
    }

    #[test]
    fn only_local_files_outside_os_directories_are_eligible() {
        assert!(protected(Path::new(r"C:\Windows\system32\example")));
        assert!(protected(Path::new(r"\\host\share\item")));
        assert!(protected(Path::new(r"C:\pagefile.sys")));
        assert!(protected(Path::new(r"C:\temp\file:stream")));
        assert!(!protected(Path::new(r"\\?\C:\temp\normal.txt")));
    }
}
