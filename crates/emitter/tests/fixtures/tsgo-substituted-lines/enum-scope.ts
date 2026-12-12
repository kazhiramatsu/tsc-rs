declare function get(): number;
export function f() {
    enum E { A = get(), B = A + 1 }
    const A = 2;
    return [E.B, A];
}
