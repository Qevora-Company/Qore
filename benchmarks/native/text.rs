fn main() {
    let mut t = String::new();
    let s = std::hint::black_box("ab");
    for _ in 0..20000000 {
        t.push_str(s)
    }
    println!("{}", std::hint::black_box(&t).len())
}
