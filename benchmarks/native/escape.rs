fn escape(cx: f64, cy: f64) -> i64 {
    let (mut x, mut y, mut n) = (0.0, 0.0, 0i64);
    while n < 200 && x * x + y * y <= 4.0 {
        let t = x * x - y * y + cx;
        y = 2.0 * x * y + cy;
        x = t;
        n += 1;
    }
    n
}
fn main() {
    let mut total = 0i64;
    for row in 0..1000i64 {
        for col in 0..1200i64 {
            total += escape(col as f64 / 400.0 - 2.0, row as f64 / 400.0 - 1.25);
        }
    }
    println!("{total}");
}
