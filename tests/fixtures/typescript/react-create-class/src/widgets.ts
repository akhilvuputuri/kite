declare function createReactClass(spec: object): unknown;
declare const React: { createClass(spec: object): unknown };

export const Widget = createReactClass({ render() { return null; } });
export const Legacy = React.createClass({ render() { return null; } });
export let assigned: unknown;
assigned = createReactClass({ render() { return null; } });
export default createReactClass({ render() { return null; } });
