fn gcd(x: i64, y: i64) -> i64 {
    let mut a = x;
    let mut b = y;
    while b != 0 {
        let r = a % b;
        a = b;
        b = r
    }
    a
}
fn main() {
    let mut x = 7i64;
    let mut total = 0i64;
    for i in 0..5000000 {
        x = (x * 48271 + 1) % 2147483647;
        total += gcd(x, i + 1)
    }
    println!("{}", total)
}
