export const f = (o: { a?: { b?: number } }, n: number | null) => {
    let x = o.a?.b ?? 0;
    x ||= 1; x &&= 2; x ??= 3;
    return [x, n ?? 1, 2 ** 3, 1_000n];
};
