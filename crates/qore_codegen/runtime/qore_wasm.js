// Runs a Qore program that was built for WebAssembly. `show(words, problem)`
// gets what it prints, and `game` the calls of `game::`. Gives its exit status.
async function qoreRun(bytes, show, game = {}) {
  let memory;
  const text = (p, n) => new TextDecoder().decode(new Uint8Array(memory.buffer, p, n));
  // Output may end in the middle of a letter.
  const decoders = [new TextDecoder(), new TextDecoder()];
  class Stop { constructor(status) { this.status = status; } }

  // The exact value of `v`, rounded half to even, as C writes it.
  const fixed = (v, decimals) => {
    const bits = new BigUint64Array(new Float64Array([v]).buffer)[0];
    const power = Number(bits >> 52n & 2047n), low = bits & (1n << 52n) - 1n;
    let top = power ? low | 1n << 52n : low, by = (power || 1) - 1075;
    top *= 10n ** BigInt(decimals);
    if (by >= 0) top <<= BigInt(by);
    else {
      const unit = 1n << BigInt(-by), left = top % unit * 2n;
      top /= unit;
      if (left > unit || left === unit && top & 1n) top++;
    }
    let digits = top.toString().padStart(decimals + 1, "0");
    if (decimals) digits = digits.slice(0, -decimals) + "." + digits.slice(-decimals);
    return (bits >> 63n ? "-" : "") + digits;
  };
  const scientific = (v, decimals) => v.toExponential(decimals).replace(/e([+-])(\d)$/, "e$10$2");

  const waiting = (f) => WebAssembly.Suspending ? new WebAssembly.Suspending(f)
    : () => { throw new Error("This program needs a newer browser: Chrome or Edge 137, Firefox 153 or Safari 27."); };
  const qore = {
    out: (p, n, problem) => show(decoders[problem].decode(new Uint8Array(memory.buffer, p, n), { stream: true }), problem === 1),
    stop: (status) => { throw new Stop(status); },
    number: (v, decimals, exponent, to) => {
      const s = (exponent ? scientific : fixed)(v, decimals);
      for (let i = 0; i < s.length; i++) new Uint8Array(memory.buffer)[to + i] = s.charCodeAt(i);
      return s.length;
    },
    parse: (p, n) => Number(text(p, n)),
    now: () => Date.now(),
    wait: waiting((ms) => new Promise((done) => setTimeout(done, ms))),
    random: (p, n) => { for (let i = 0; i < n; i += 65536) crypto.getRandomValues(new Uint8Array(memory.buffer, p + i, Math.min(65536, n - i))); },
    sin: Math.sin, cos: Math.cos, tan: Math.tan, exp: Math.exp, log: Math.log, pow: Math.pow, atan2: Math.atan2,
    game_open: (p, n, w, h) => game.open(text(p, n), w, h),
    game_next: waiting(() => game.next()),
    game_rect: (x, y, w, h, c, n) => game.rect(x, y, w, h, text(c, n)),
    game_circle: (x, y, r, c, n) => game.circle(x, y, r, text(c, n)),
    game_line: (x1, y1, x2, y2, w, c, n) => game.line(x1, y1, x2, y2, w, text(c, n)),
    game_text: (p, m, x, y, size, c, n) => game.text(text(p, m), x, y, size, text(c, n)),
    game_key: (p, n, fresh) => game.key(text(p, n), fresh === 1),
    game_mouse: (what) => game.mouse(what),
    game_beep: (pitch, seconds) => game.beep(pitch, seconds),
  };
  const { instance } = await WebAssembly.instantiate(bytes, { qore });
  memory = instance.exports.memory;
  const { start } = instance.exports;
  try {
    return await (WebAssembly.promising ? WebAssembly.promising(start) : start)();
  } catch (e) {
    if (e instanceof Stop) return e.status;
    if (e instanceof RangeError || e instanceof WebAssembly.RuntimeError) {
      show(`the program crashed: ${e.message}\n`, true);
      return 1;
    }
    throw e;
  }
}
