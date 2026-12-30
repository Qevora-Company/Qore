fn fill(n: i64, seed: i64) -> Vec<f64> {
    let mut v = Vec::new();
    let mut x = seed;
    for _ in 0..n * n {
        x = (x * 48271 + 1) % 2147483647;
        v.push((x % 1000) as f64 / 1000.0)
    }
    v
}
fn multiply(a: &Vec<f64>, b: &Vec<f64>, c: &mut Vec<f64>, n: i64) {
    for i in 0..n {
        for k in 0..n {
            let f = a[(i * n + k) as usize];
            for j in 0..n {
                c[(i * n + j) as usize] += f * b[(k * n + j) as usize]
            }
        }
    }
}
fn main() {
    let n = std::env::args().count() as i64 * 700;
    let a = fill(n, 7);
    let b = fill(n, 11);
    let mut c: Vec<f64> = Vec::new();
    for _ in 0..n * n {
        c.push(0.0)
    }
    multiply(&a, &b, &mut c, n);
    let mut sum = 0.0;
    for x in &c {
        sum += x
    }
    println!("{:.3}", sum)
}
