declare global { interface Window { k: number } }
declare module "./lib.js" { interface X {} }
declare const g: number;
export const v = typeof g;
