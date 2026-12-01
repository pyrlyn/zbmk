;; Recursive Fibonacci: a call-heavy CPU benchmark. Import-free, so it runs on runtimes
;; without WASI (kwa). fib(20) = 6765, fib(30) = 832040, fib(40) = 102334155.
(module
  (func $fib (export "fib") (param $n i64) (result i64)
    (if (result i64) (i64.lt_u (local.get $n) (i64.const 2))
      (then (local.get $n))
      (else
        (i64.add
          (call $fib (i64.sub (local.get $n) (i64.const 1)))
          (call $fib (i64.sub (local.get $n) (i64.const 2))))))))
