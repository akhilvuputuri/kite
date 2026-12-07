export class A {
    x: number | undefined;
    y = 1;
    declare z: number;
    #p = 2;
    static s = 3;
    has(o: object) { return #p in o; }
    constructor(public q: number) {}
}
