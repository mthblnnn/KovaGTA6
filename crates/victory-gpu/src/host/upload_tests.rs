//! Upload reuse must wait for recording reset and retain no external owners.
use super::*;

#[test]
fn upload_storage_is_bounded_and_critical_commit_keeps_none() {
    assert_eq!(upload_budget(false, false), 128 << 20);
    assert_eq!(upload_budget(false, true), 64 << 20);
    assert_eq!(upload_budget(true, false), 0);
    assert_eq!(upload_budget(true, true), 0);
    for (request, expected) in [(0, 4096), (4097, 8192), (1 << 20, 1 << 20),
        ((1 << 20) + 1, 2 << 20), (17 << 20, 17 << 20), (u64::MAX, u64::MAX)] {
        assert_eq!(upload_alloc_size(request), expected);
    }
}

#[test]
fn external_owners_prevent_reuse_and_heap_kinds_do_not_mix() {
    let Some(host) = host() else { return };
    let mut pool = UploadPool::default();
    let (buffer, data) = host.upload_buffer(4096).unwrap();
    let external = buffer.clone();
    let entry = UploadEntry { buffer, data: data as usize, size: 4096, shared: false };
    let entry = pool.give(entry, 8192).expect("an external owner must block reuse");
    assert!(pool.kept.is_empty());
    drop(external);
    let upload_id = entry.buffer.as_raw();
    assert!(pool.give(entry, 8192).is_none());
    assert!(pool.take(4096, true).is_none(), "UPLOAD storage cannot serve a GPU-writable request");
    assert_eq!(pool.bytes, 4096);
    let entry = pool.take(4096, false).unwrap();
    assert_eq!(entry.buffer.as_raw(), upload_id);
    assert_eq!(pool.bytes, 0);
    assert!(pool.give(entry, 8192).is_none());
    assert_eq!(pool.trim(0).len(), 1);
    assert_eq!(pool.bytes, 0);

    // Two custom write-back resources are actual GPU-writable allocations;
    // pressure trimming removes oldest entries while retaining the hot one.
    let mut ids = Vec::new();
    for _ in 0..2 {
        let (buffer, data) = host.shared_buffer(4096).unwrap();
        ids.push(buffer.as_raw());
        assert!(pool.give(UploadEntry { buffer, data: data as usize, size: 4096, shared: true }, 8192).is_none());
    }
    assert_eq!(pool.trim(4096).len(), 1);
    assert!(pool.take(4096, false).is_none());
    assert_eq!(pool.take(4096, true).unwrap().buffer.as_raw(), ids[1]);
    assert_eq!(pool.bytes, 0);
}

#[test]
fn a_gpu_copy_keeps_its_upload_until_completion_then_reuses_the_mapping() {
    let Some(host) = host() else { return };
    if upload_pool_budget() == 0 { return; }
    trim_upload_pool(0);
    let list = host.new_list().unwrap();
    let (upload, data) = list.pooled_upload(host, 4096).unwrap();
    let id = upload.as_raw();
    // SAFETY: the upload is our persistently mapped buffer of at least 4096 bytes.
    unsafe { data.write_bytes(0x5b, 4096); }
    let back = host.read_back_buffer(4096).unwrap();
    list.keep(&back);
    list.keep(&upload); // This recording's additional owner must drop before pooling.
    // SAFETY: live resources held by this open list and a valid range.
    unsafe { list.list.CopyBufferRegion(&back, 0, &upload, 0, 4096); }
    assert!(!UPLOAD_POOL.lock().unwrap().kept.iter().any(|e| e.buffer.as_raw() == id));
    let other = take_upload(host, 4096, card_steps::stage() > 1).unwrap();
    assert_ne!(other.buffer.as_raw(), id, "a pending recording still owns the original upload");
    drop(other);
    list.close();
    host.execute(&[&list]);
    settle_for_fence();
    let mut read = std::ptr::null_mut();
    // SAFETY: the GPU has completed the copy; the readback has 4096 bytes.
    unsafe { back.Map(0, None, Some(&mut read)).unwrap(); }
    assert!(unsafe { std::slice::from_raw_parts(read.cast::<u8>(), 4096) }.iter().all(|&b| b == 0x5b));
    // SAFETY: close the mapping just opened for the completed readback.
    unsafe { back.Unmap(0, None); }
    drop(upload);
    drop(list);
    let recycled = take_upload(host, 4096, card_steps::stage() > 1).unwrap();
    assert_eq!(recycled.buffer.as_raw(), id, "completed recording returns its exclusive upload");
    assert_eq!(recycled.data, data as usize, "persistent mapping is reused with its resource");
    // SAFETY: recycled owns the same mapping after all old GPU work completed.
    unsafe { (recycled.data as *mut u8).write_bytes(0x72, 4096); }
    drop(recycled);
    trim_upload_pool(0);
}

#[test]
fn sparse_deferred_fill_overwrites_poison_in_a_reused_gpu_upload() {
    use windows_sys::Win32::System::Memory::*;
    let Some(host) = host() else { return };
    if upload_pool_budget() == 0 { return; }
    const SIZE: usize = 2 << 16;
    trim_upload_pool(0);
    // SAFETY: a private reservation; only the two explicitly committed
    // islands below are directly written. Deferred fill must zero the rest.
    let source = unsafe { VirtualAlloc(std::ptr::null(), SIZE, MEM_RESERVE, PAGE_NOACCESS).cast::<u8>() };
    assert!(!source.is_null());
    let mut expected = vec![0; SIZE];
    for (offset, value) in [(0, 0x31), (SIZE - 4096, 0x79)] {
        assert_eq!(unsafe { VirtualAlloc(source.add(offset).cast(), 4096, MEM_COMMIT, PAGE_READWRITE) },
            unsafe { source.add(offset).cast() });
        unsafe { source.add(offset).write_bytes(value, 4096); }
        expected[offset..offset + 4096].fill(value);
    }
    let entry = take_upload(host, SIZE as u64, card_steps::stage() > 1).unwrap();
    let id = entry.buffer.as_raw();
    unsafe { (entry.data as *mut u8).write_bytes(0xcd, SIZE); }
    give_uploads(std::iter::once(entry));
    let list = host.new_list().unwrap();
    let (upload, data) = list.pooled_upload(host, SIZE as u64).unwrap();
    assert_eq!(upload.as_raw(), id, "the fill must exercise poisoned reused storage");
    list.defer_fill_buffer(&upload, data, source, SIZE);
    let back = host.read_back_buffer(SIZE as u64).unwrap();
    list.keep(&back);
    unsafe { list.list.CopyBufferRegion(&back, 0, &upload, 0, SIZE as u64); }
    list.close();
    host.execute(&[&list]);
    settle_for_fence();
    let mut read = std::ptr::null_mut();
    unsafe { back.Map(0, None, Some(&mut read)).unwrap(); }
    assert_eq!(unsafe { std::slice::from_raw_parts(read.cast::<u8>(), SIZE) }, expected);
    unsafe {
        back.Unmap(0, None);
        assert_ne!(VirtualFree(source.cast(), 0, MEM_RELEASE), 0);
    }
    drop(upload);
    drop(list);
    trim_upload_pool(0);
}
