declare namespace JSX {
    interface IntrinsicElements { [name: string]: any }
    interface Element {}
    interface ElementChildrenAttribute { children: {} }
}
declare module "react" {
    const React: { version: string };
    export default React;
    export const Fragment: unknown;
}
