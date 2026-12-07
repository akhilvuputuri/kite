export interface Props<T> { name: T; count: number }
export const label = "label";
export const h = (tag: string, props: unknown, ...children: unknown[]) => ({ tag, props, children });
