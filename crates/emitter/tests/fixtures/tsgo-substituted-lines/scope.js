export var N;
(function (N) {
    N.a = 1;
    let Inner;
    (function (Inner) {
        function f() { return { a: N.a }; }
        Inner.f = f;
    })(Inner = N.Inner || (N.Inner = {}));
    N.pair = { a: N.a, other: N.a };
})(N || (N = {}));
const a = 2;
export const plain = { a };
