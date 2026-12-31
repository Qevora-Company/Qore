fn fib(n: i64) -> i64 {
    if n < 2 {
        n
    } else {
        fib(n - 1) + fib(n - 2)
    }
}
fn main() {
    let mut x = 7i64;
    for _ in 0..1000 {
        x = (x * 48271 + 1) % 2147483647
    }
    println!("{}", fib(39 + x % 2))
}
