use std::fmt::Write;
fn main() {
    let mut t = String::new();
    for i in 0..3000000i64 {
        write!(t, "item {} of group {}, ", i * 7, i % 13).unwrap()
    }
    println!("{}", std::hint::black_box(&t).len())
}
