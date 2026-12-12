export function f() {
    let E;
    (function (E) {
        E[E["A"] = get()] = "A";
        E[E["B"] = E.A + 1] = "B";
    })(E || (E = {}));
    const A = 2;
    return [E.B, A];
}
