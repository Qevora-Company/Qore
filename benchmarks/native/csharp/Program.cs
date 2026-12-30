// The programs of benchmarks/native in C#: `bench <name>`. They use arrays
// where the size is known, which is what C# is fastest with.
using System.Text;

Console.WriteLine(args[0] switch
{
    "collatz" => Collatz(),
    "escape" => Escape(),
    "fib" => FibMain(),
    "gcd" => GcdMain(),
    "heat" => Heat(),
    "lcs" => LcsMain(),
    "matrix" => Matrix(),
    "nbody" => Bodies.Run(),
    "report" => Report(),
    "sieve" => Sieve(),
    "sort" => Sort(),
    "text" => Text(),
    _ => throw new ArgumentException(args[0]),
});

static long Steps(long n)
{
    long count = 0;
    while (n != 1)
    {
        if (n % 2 == 0) n /= 2; else n = n * 3 + 1;
        count++;
    }
    return count;
}

static string Collatz()
{
    long best = 0, at = 0;
    for (long i = 1; i < 2000000; i++)
    {
        var s = Steps(i);
        if (s > best) { best = s; at = i; }
    }
    return $"{at * 1000 + best}";
}

static long EscapeTime(double cx, double cy)
{
    double x = 0, y = 0;
    long n = 0;
    while (n < 200 && x * x + y * y <= 4.0)
    {
        var t = x * x - y * y + cx;
        y = 2.0 * x * y + cy;
        x = t;
        n++;
    }
    return n;
}

static string Escape()
{
    long total = 0;
    for (long row = 0; row < 1000; row++)
        for (long col = 0; col < 1200; col++)
            total += EscapeTime(col / 400.0 - 2.0, row / 400.0 - 1.25);
    return $"{total}";
}

static long Fib(long n) => n < 2 ? n : Fib(n - 1) + Fib(n - 2);

static string FibMain()
{
    long x = 7;
    for (var i = 0; i < 1000; i++) x = (x * 48271 + 1) % 2147483647;
    return $"{Fib(39 + x % 2)}";
}

static long Gcd(long a, long b)
{
    while (b != 0) (a, b) = (b, a % b);
    return a;
}

static string GcdMain()
{
    long x = 7, total = 0;
    for (long i = 0; i < 5000000; i++)
    {
        x = (x * 48271 + 1) % 2147483647;
        total += Gcd(x, i + 1);
    }
    return $"{total}";
}

static void Step(double[] from, double[] to, int n)
{
    for (var y = 1; y < n - 1; y++)
        for (var x = 1; x < n - 1; x++)
        {
            var i = y * n + x;
            to[i] = from[i] + 0.1 * (from[i - 1] + from[i + 1] + from[i - n] + from[i + n] - 4.0 * from[i]);
        }
}

static string Heat()
{
    const int n = 600;
    double[] a = new double[n * n], b = new double[n * n];
    for (var i = 0; i < n * n; i++) a[i] = b[i] = i % 97;
    for (var i = 0; i < 200; i++)
    {
        Step(a, b, n);
        Step(b, a, n);
    }
    var sum = 0.0;
    foreach (var v in a) sum += v;
    return $"{sum:F3}";
}

static long[] Letters(int n, long x)
{
    var v = new long[n];
    for (var i = 0; i < n; i++)
    {
        x = (x * 48271 + 1) % 2147483647;
        v[i] = x % 4;
    }
    return v;
}

static long Lcs(long[] a, long[] b)
{
    var row = new long[b.Length + 1];
    for (var i = 0; i < a.Length; i++)
    {
        long diagonal = 0;
        for (var j = 0; j < b.Length; j++)
        {
            var above = row[j + 1];
            if (a[i] == b[j]) row[j + 1] = diagonal + 1;
            else if (row[j] > above) row[j + 1] = row[j];
            diagonal = above;
        }
    }
    return row[b.Length];
}

static string LcsMain() => $"{Lcs(Letters(12000, 7), Letters(12000, 11))}";

static double[] Fill(int n, long x)
{
    var v = new double[n * n];
    for (var i = 0; i < v.Length; i++)
    {
        x = (x * 48271 + 1) % 2147483647;
        v[i] = x % 1000 / 1000.0;
    }
    return v;
}

static void Multiply(double[] a, double[] b, double[] c, int n)
{
    for (var i = 0; i < n; i++)
        for (var k = 0; k < n; k++)
        {
            var f = a[i * n + k];
            for (var j = 0; j < n; j++) c[i * n + j] += f * b[k * n + j];
        }
}

static string Matrix()
{
    const int n = 700;
    double[] a = Fill(n, 7), b = Fill(n, 11), c = new double[n * n];
    Multiply(a, b, c, n);
    var sum = 0.0;
    foreach (var v in c) sum += v;
    return $"{sum:F3}";
}

static string Report()
{
    var t = new StringBuilder();
    for (long i = 0; i < 3000000; i++) t.Append($"item {i * 7} of group {i % 13}, ");
    return $"{t.Length}";
}

static string Sieve()
{
    const int n = 20000000;
    var v = new bool[n];
    Array.Fill(v, true);
    for (long i = 2; i * i < n; i++)
        if (v[i])
            for (var j = i * i; j < n; j += i) v[j] = false;
    long c = 0;
    for (var k = 2; k < n; k++) if (v[k]) c++;
    return $"{c}";
}

static void Sift(long[] v, long start, long end)
{
    var root = start;
    while (root * 2 + 1 < end)
    {
        var child = root * 2 + 1;
        if (child + 1 < end && v[child] < v[child + 1]) child++;
        long a = v[root], b = v[child];
        if (a >= b) return;
        v[root] = b;
        v[child] = a;
        root = child;
    }
}

static string Sort()
{
    const long n = 2000000;
    var v = new long[n];
    long x = 7;
    for (long i = 0; i < n; i++)
    {
        x = (x * 48271 + 1) % 2147483647;
        v[i] = x;
    }
    for (var s = n / 2; s-- > 0;) Sift(v, s, n);
    for (var e = n; --e > 0;)
    {
        (v[0], v[e]) = (v[e], v[0]);
        Sift(v, 0, e);
    }
    return $"{v[0]}\n{v[n / 2]}";
}

static string Text()
{
    var t = new StringBuilder();
    for (var i = 0; i < 20000000; i++) t.Append("ab");
    return $"{t.Length}";
}

struct Body(double x, double y, double z, double vx, double vy, double vz, double mass)
{
    public double X = x, Y = y, Z = z, Vx = vx, Vy = vy, Vz = vz, Mass = mass;
}

static class Bodies
{
    static void Advance(Body[] bodies, double dt)
    {
        for (var i = 0; i < bodies.Length; i++)
        {
            ref var a = ref bodies[i];
            for (var j = i + 1; j < bodies.Length; j++)
            {
                ref var b = ref bodies[j];
                double dx = a.X - b.X, dy = a.Y - b.Y, dz = a.Z - b.Z;
                var d2 = dx * dx + dy * dy + dz * dz;
                var mag = dt / (d2 * Math.Sqrt(d2));
                double mi = a.Mass * mag, mj = b.Mass * mag;
                a.Vx -= dx * mj;
                a.Vy -= dy * mj;
                a.Vz -= dz * mj;
                b.Vx += dx * mi;
                b.Vy += dy * mi;
                b.Vz += dz * mi;
            }
        }
        foreach (ref var b in bodies.AsSpan())
        {
            b.X += dt * b.Vx;
            b.Y += dt * b.Vy;
            b.Z += dt * b.Vz;
        }
    }

    static double Energy(Body[] b)
    {
        var e = 0.0;
        for (var i = 0; i < b.Length; i++)
        {
            e += 0.5 * b[i].Mass * (b[i].Vx * b[i].Vx + b[i].Vy * b[i].Vy + b[i].Vz * b[i].Vz);
            for (var j = i + 1; j < b.Length; j++)
            {
                double dx = b[i].X - b[j].X, dy = b[i].Y - b[j].Y, dz = b[i].Z - b[j].Z;
                e -= b[i].Mass * b[j].Mass / Math.Sqrt(dx * dx + dy * dy + dz * dz);
            }
        }
        return e;
    }

    public static string Run()
    {
        Body[] bodies =
        [
            new(0, 0, 0, 0, 0, 0, 39.47),
            new(4.84, -1.16, -0.1, 0.6, 2.81, -0.02, 0.037),
            new(8.34, 4.12, -0.4, -1.01, 1.82, 0.008, 0.011),
            new(12.89, -15.11, -0.22, 1.08, 0.86, -0.01, 0.0017),
            new(15.37, -25.9, 0.17, 0.97, 0.59, -0.03, 0.002),
        ];
        for (var i = 0; i < 5000000; i++) Advance(bodies, 0.01);
        return $"{Energy(bodies):F9}";
    }
}
