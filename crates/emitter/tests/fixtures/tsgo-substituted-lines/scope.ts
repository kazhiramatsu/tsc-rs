export namespace N {
    export const a = 1;
    export namespace Inner {
        export function f() { return { a }; }
    }
    export const pair = { a, other: a };
}
const a = 2;
export const plain = { a };
