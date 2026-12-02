//! COM lifetime regression: repeated command references hold one owner until reset.
use super::Deferred;
use std::ffi::c_void;
use std::sync::{Arc, atomic::{AtomicBool, AtomicU32, Ordering}};
use windows::core::{GUID, HRESULT, IUnknown, IUnknown_Vtbl, Interface};

#[repr(C)]
struct Tracked {
    vtable: &'static IUnknown_Vtbl,
    refs: Arc<AtomicU32>,
    alive: Arc<AtomicBool>,
}
unsafe extern "system" fn query(this: *mut c_void, iid: *const GUID, out: *mut *mut c_void) -> HRESULT {
    if iid.is_null() || out.is_null() { return HRESULT(0x80004003u32 as i32); }
    unsafe { out.write(std::ptr::null_mut()); }
    if unsafe { *iid } != IUnknown::IID { return HRESULT(0x80004002u32 as i32); }
    unsafe { out.write(this); add_ref(this); }
    HRESULT(0)
}
unsafe extern "system" fn add_ref(this: *mut c_void) -> u32 {
    unsafe { &*this.cast::<Tracked>() }.refs.fetch_add(1,Ordering::Relaxed)+1
}
unsafe extern "system" fn release(this: *mut c_void) -> u32 {
    let object=unsafe { &*this.cast::<Tracked>() };
    let left=object.refs.fetch_sub(1,Ordering::Release)-1;
    if left==0 {
        std::sync::atomic::fence(Ordering::Acquire);
        object.alive.store(false,Ordering::Relaxed);
        drop(unsafe { Box::from_raw(this.cast::<Tracked>()) });
    }
    left
}
static VTABLE: IUnknown_Vtbl=IUnknown_Vtbl { QueryInterface:query, AddRef:add_ref, Release:release };

#[test]
fn repeated_references_keep_the_object_alive_until_recording_reset() {
    let refs=Arc::new(AtomicU32::new(1));
    let alive=Arc::new(AtomicBool::new(true));
    let raw=Box::into_raw(Box::new(Tracked { vtable:&VTABLE,refs:refs.clone(),alive:alive.clone() }));
    let object=unsafe { IUnknown::from_raw(raw.cast()) };
    let mut recording=Deferred::default();
    for _ in 0..1024 { recording.keep_object(&object); }
    drop(object);
    assert!(alive.load(Ordering::Relaxed),"commands must own a reference after the caller releases it");
    assert_eq!(refs.load(Ordering::Relaxed),1,"repeated uses must not accumulate COM owners");
    recording=Deferred::default();
    assert!(!alive.load(Ordering::Relaxed),"reset must release the last owner");
    assert_eq!(refs.load(Ordering::Relaxed),0);
    assert!(recording.kept_objects.is_empty());
}
