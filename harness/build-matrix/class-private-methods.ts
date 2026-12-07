export class P { #m() { return 1; } static #s = 2; get #g() { return 3; } call() { return this.#m() + P.#s + this.#g; } }
