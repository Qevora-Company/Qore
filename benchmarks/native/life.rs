fn neighbours(grid: &Vec<Vec<i64>>, y: usize, x: usize) -> i64 {
    let size = grid.len();
    let mut n = 0;
    for dy in 0..3 {
        for dx in 0..3 {
            n += grid[(y + dy + size - 1) % size][(x + dx + size - 1) % size];
        }
    }
    n - grid[y][x]
}

fn step(grid: &Vec<Vec<i64>>) -> Vec<Vec<i64>> {
    let size = grid.len();
    let mut next = vec![vec![0; size]; size];
    for y in 0..size {
        for x in 0..size {
            let n = neighbours(grid, y, x);
            if n == 3 || (n == 2 && grid[y][x] == 1) {
                next[y][x] = 1;
            }
        }
    }
    next
}

fn main() {
    let size = 512;
    let mut grid = vec![vec![0i64; size]; size];
    let mut seed: i64 = 42;
    for y in 0..size {
        for x in 0..size {
            seed = (seed * 1103515245 + 12345) % 2147483648;
            if seed / 65536 % 3 == 0 {
                grid[y][x] = 1;
            }
        }
    }
    for _ in 0..40 {
        grid = step(&grid);
    }
    let mut alive = 0;
    for row in &grid {
        for cell in row {
            alive += cell;
        }
    }
    println!("{}", alive);
}
