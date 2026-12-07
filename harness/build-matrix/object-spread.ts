export const f = ({ a, ...rest }: { a: number; b: number }) => ({ ...rest, a });
