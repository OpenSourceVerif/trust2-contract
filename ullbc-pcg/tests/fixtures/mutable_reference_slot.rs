pub fn store<'a,'b,T>(x: &'a mut &'b T, y: &'b T) -> u32 { *x = y; 7 }
pub fn store_read<'a,'b,T>(x: &'a mut &'b T, y: &'b T) -> &'b T { *x = y; *x }
pub fn reborrow_nested<'a, 'b, T>(x: &'a mut &'b mut T) -> &'a mut T { *x }

pub fn reborrow_deeper<'a, 'b, 'c, T>(x: &'a mut &'b mut &'c mut T) -> &'a mut T { **x }
