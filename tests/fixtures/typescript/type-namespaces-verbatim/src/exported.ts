import { type Shape, value } from "./lib.js";
export namespace Geometry {
    export type Kind = Shape["kind"];
    export interface Point { x: number; y: number }
    export namespace Deep.Er { export type V = typeof value; }
}
namespace Empty {}
export type K = Geometry.Kind;
