pub fn slice_identity(x: &[i32]) -> &[i32] { x }
pub fn reborrow_slice(x: &mut [i32]) -> &mut [i32] { &mut *x }
pub fn array_identity<const N: usize>(x: &[i32; N]) -> &[i32; N] { x }
pub fn generic_slice<T>(x: &[T]) -> &[T] { x }
pub fn read_element(x: &[i32], i: usize) -> i32 { x[i] }
pub fn nested_slice<'a, 'b>(v: &'a [&'b i32]) -> &'b i32 { v[0] }

pub struct Record {
    payload: Option<[i32; 2]>,
}

pub fn compare_projected_array(record: &Record) -> bool {
    let payload = &record.payload;
    match payload {
        Some([first, second]) => {
            let first = &*first;
            let second = &*second;
            *first == *second
        }
        None => false,
    }
}
