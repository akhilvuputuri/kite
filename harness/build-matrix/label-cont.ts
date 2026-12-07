export function f() { outer: for (const a of [1]) { for (const b of [2]) { if (a) continue outer; void b; } } }
