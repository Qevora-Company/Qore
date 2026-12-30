fn main() {
    let n: i64 = std::env::args().count() as i64 * 20000000;
    let mut v: Vec<bool> = Vec::new();
    for _ in 0..n {
        v.push(true)
    }
    let mut i = 2i64;
    while i * i < n {
        if v[i as usize] {
            let mut j = i * i;
            while j < n {
                v[j as usize] = false;
                j += i
            }
        }
        i += 1
    }
    let mut c = 0i64;
    for k in 2..n {
        if v[k as usize] {
            c += 1
        }
    }
    println!("{}", c)
}
