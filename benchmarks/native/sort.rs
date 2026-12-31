fn less(a: i64, b: i64) -> bool {
    a < b
}
fn sift(v: &mut Vec<i64>, start: i64, end: i64) {
    let mut root = start;
    while root * 2 + 1 < end {
        let mut child = root * 2 + 1;
        if child + 1 < end && less(v[child as usize], v[(child + 1) as usize]) {
            child += 1
        }
        let a = v[root as usize];
        let b = v[child as usize];
        if !less(a, b) {
            return;
        }
        v[root as usize] = b;
        v[child as usize] = a;
        root = child
    }
}
fn main() {
    let n: i64 = std::env::args().count() as i64 * 2000000;
    let mut v: Vec<i64> = Vec::new();
    let mut x = 7i64;
    for _ in 0..n {
        x = (x * 48271 + 1) % 2147483647;
        v.push(x)
    }
    let mut s = n / 2;
    while s > 0 {
        s -= 1;
        sift(&mut v, s, n)
    }
    let mut e = n;
    while e > 1 {
        e -= 1;
        let a = v[0];
        let b = v[e as usize];
        v[0] = b;
        v[e as usize] = a;
        sift(&mut v, 0, e)
    }
    println!("{}\n{}", v[0], v[(n / 2) as usize])
}
