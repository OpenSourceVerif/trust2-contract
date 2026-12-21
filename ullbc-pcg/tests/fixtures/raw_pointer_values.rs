pub struct Slot<T> {
    pub pointer: *const T,
}

pub fn same<T>(left: &Slot<T>, right: &Slot<T>) -> bool {
    left.pointer == right.pointer
}

pub fn take_const(value: u32) -> *const u32 {
    &raw const value
}

pub fn take_mut(mut value: u32) -> *mut u32 {
    &raw mut value
}

pub unsafe fn dereference(pointer: *const u32) -> u32 {
    unsafe { *pointer }
}

pub fn reborrow_raw(mut value: u32) -> u32 {
    let pointer = &raw mut value;
    let borrowed = unsafe { &mut *pointer };
    *borrowed = 7;
    *borrowed
}

pub unsafe fn replace_address(value: u32, other: *const u32) -> u32 {
    let mut pointer = &raw const value;
    let first = unsafe { *pointer };
    pointer = other;
    first + unsafe { *pointer }
}

pub unsafe fn drop_from_cell<T>(cell: &std::cell::UnsafeCell<std::mem::MaybeUninit<T>>) {
    unsafe { (*cell.get()).assume_init_drop() };
}

pub unsafe fn borrow_raw_field(holder: &Slot<u32>) -> &u32 {
    unsafe { &*holder.pointer }
}

pub struct Link {
    pub next: *mut Link,
    pub value: u32,
}

pub unsafe fn update_next(pointer: &*mut Link) {
    unsafe { (*(**pointer).next).value = 7 };
}

pub struct AtomicSlot<T> {
    pointer: std::sync::atomic::AtomicPtr<T>,
}

pub fn load_atomic_pointer<T>(slot: &AtomicSlot<T>) -> *mut T {
    slot.pointer.load(std::sync::atomic::Ordering::Acquire)
}
