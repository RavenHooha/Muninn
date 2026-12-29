//! Lists of strings in several languages.

use super::{length, put, refuse, same, set, text, E_FAIL};
use crate::names::Names;
use windows::Win32::Graphics::DirectWrite::*;
use windows_core::{implement, Result, BOOL, PCWSTR, PWSTR};

#[implement(IDWriteLocalizedStrings, Agile = false)]
pub struct Strings(pub Names);

impl Strings {
    pub fn interface(names: Names) -> IDWriteLocalizedStrings {
        Strings(names).into()
    }

    fn at(&self, i: u32) -> Result<&(alloc::string::String, alloc::string::String)> {
        self.0.get(i as usize).ok_or(E_FAIL.into())
    }
}

impl IDWriteLocalizedStrings_Impl for Strings_Impl {
    fn GetCount(&self) -> u32 {
        self.0.len() as u32
    }

    fn FindLocaleName(&self, localename: &PCWSTR, index: *mut u32, exists: *mut BOOL) -> Result<()> {
        let wanted = text(localename).unwrap_or_default();
        let found = self.0.iter().position(|n| same(&n.0, &wanted));
        set(index, found.map_or(u32::MAX, |i| i as u32));
        set(exists, found.is_some().into());
        Ok(())
    }

    fn GetLocaleNameLength(&self, index: u32) -> Result<u32> {
        Ok(length(&self.at(index)?.0))
    }

    fn GetLocaleName(&self, index: u32, localename: PWSTR, size: u32) -> Result<()> {
        put(&self.at(index)?.0, localename, size)
    }

    fn GetStringLength(&self, index: u32) -> Result<u32> {
        Ok(length(&self.at(index)?.1))
    }

    fn GetString(&self, index: u32, stringbuffer: PWSTR, size: u32) -> Result<()> {
        put(&self.at(index)?.1, stringbuffer, size)
    }
}

/// The values a property has over a font set.
#[implement(IDWriteStringList, Agile = false)]
pub struct List(pub Names);

impl IDWriteStringList_Impl for List_Impl {
    fn GetCount(&self) -> u32 {
        self.0.len() as u32
    }

    fn GetLocaleNameLength(&self, listindex: u32) -> Result<u32> {
        self.0.get(listindex as usize).map_or(refuse(E_FAIL), |n| Ok(length(&n.0)))
    }

    fn GetLocaleName(&self, listindex: u32, localename: PWSTR, size: u32) -> Result<()> {
        self.0.get(listindex as usize).map_or(refuse(E_FAIL), |n| put(&n.0, localename, size))
    }

    fn GetStringLength(&self, listindex: u32) -> Result<u32> {
        self.0.get(listindex as usize).map_or(refuse(E_FAIL), |n| Ok(length(&n.1)))
    }

    fn GetString(&self, listindex: u32, stringbuffer: PWSTR, stringbuffersize: u32) -> Result<()> {
        self.0.get(listindex as usize).map_or(refuse(E_FAIL), |n| put(&n.1, stringbuffer, stringbuffersize))
    }
}
