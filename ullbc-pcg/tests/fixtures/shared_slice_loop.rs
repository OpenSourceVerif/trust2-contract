pub struct Series<'a> {
    pub first: &'a [u8],
    pub second: &'a [u8],
}

fn tick(_: usize) {}

pub fn same_field(series: &Series<'_>) {
    let mut current = series.first;
    while true {
        current = &current[0..];
        tick(current.len());
    }
}

pub fn different_field(series: &Series<'_>) {
    let mut current = series.first;
    let other = series.second;
    while true {
        tick(current.len());
        current = &other[0..];
    }
}
