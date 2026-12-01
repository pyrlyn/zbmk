;; A memory benchmark: fills `kib` KiB of linear memory with a byte pattern, then hashes it
;; `rounds` times with 32-bit FNV-1a (the hash carries over between rounds). Exercises byte
;; loads and stores. Memory is 16 pages (1 MiB); `kib` is clamped to 1024. Import-free.
(module
  (memory 16)
  (func (export "fnv") (param $kib i32) (param $rounds i32) (result i32)
    (local $len i32) (local $i i32) (local $h i32)
    (local.set $len
      (i32.shl
        (select (local.get $kib) (i32.const 1024) (i32.le_u (local.get $kib) (i32.const 1024)))
        (i32.const 10)))
    ;; fill: byte i = (i * 31) & 255
    (local.set $i (i32.const 0))
    (block $filled
      (loop $fill
        (br_if $filled (i32.ge_u (local.get $i) (local.get $len)))
        (i32.store8 (local.get $i) (i32.mul (local.get $i) (i32.const 31)))
        (local.set $i (i32.add (local.get $i) (i32.const 1)))
        (br $fill)))
    (local.set $h (i32.const 0x811c9dc5))
    (block $hashed
      (loop $round
        (br_if $hashed (i32.eqz (local.get $rounds)))
        (local.set $i (i32.const 0))
        (block $end
          (loop $byte
            (br_if $end (i32.ge_u (local.get $i) (local.get $len)))
            (local.set $h
              (i32.mul
                (i32.xor (local.get $h) (i32.load8_u (local.get $i)))
                (i32.const 0x01000193)))
            (local.set $i (i32.add (local.get $i) (i32.const 1)))
            (br $byte)))
        (local.set $rounds (i32.sub (local.get $rounds) (i32.const 1)))
        (br $round)))
    (local.get $h)))
