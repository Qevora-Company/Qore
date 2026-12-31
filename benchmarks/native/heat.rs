fn step(from: &Vec<f64>, to: &mut Vec<f64>, n: usize) {
    for y in 1..n - 1 {
        for x in 1..n - 1 {
            let i = y * n + x;
            to[i] = from[i] + 0.1 * (from[i - 1] + from[i + 1] + from[i - n] + from[i + n] - 4.0 * from[i]);
        }
    }
}
fn main() {
    let n = 600usize;
    let mut a: Vec<f64> = Vec::new();
    let mut b: Vec<f64> = Vec::new();
    for i in 0..n * n {
        a.push((i % 97) as f64);
        b.push((i % 97) as f64);
    }
    for _ in 0..200 {
        step(&a, &mut b, n);
        step(&b, &mut a, n);
    }
    let mut sum = 0.0;
    for i in 0..n * n { sum += a[i] }
    println!("{sum:.3}");
}
