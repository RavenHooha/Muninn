; Fills every callee-saved register with garbage, saving each the way
; the x64 rules say - pushes for the general ones, UWOP_SAVE_XMM128 for
; XMM6 to XMM15 - and then calls something that throws. Unwinding past
; this frame has to give the catching function its own values back.
extern thrower_c:proc

_TEXT segment
clobber_and_throw proc frame
    push rbx
    .pushreg rbx
    push rbp
    .pushreg rbp
    push rsi
    .pushreg rsi
    push rdi
    .pushreg rdi
    push r12
    .pushreg r12
    push r13
    .pushreg r13
    push r14
    .pushreg r14
    push r15
    .pushreg r15
    sub rsp, 0c8h
    .allocstack 0c8h
    movaps [rsp + 20h], xmm6
    .savexmm128 xmm6, 20h
    movaps [rsp + 30h], xmm7
    .savexmm128 xmm7, 30h
    movaps [rsp + 40h], xmm8
    .savexmm128 xmm8, 40h
    movaps [rsp + 50h], xmm9
    .savexmm128 xmm9, 50h
    movaps [rsp + 60h], xmm10
    .savexmm128 xmm10, 60h
    movaps [rsp + 70h], xmm11
    .savexmm128 xmm11, 70h
    movaps [rsp + 80h], xmm12
    .savexmm128 xmm12, 80h
    movaps [rsp + 90h], xmm13
    .savexmm128 xmm13, 90h
    movaps [rsp + 0a0h], xmm14
    .savexmm128 xmm14, 0a0h
    movaps [rsp + 0b0h], xmm15
    .savexmm128 xmm15, 0b0h
    .endprolog

    mov rbx, 0bad0bad0bad0badh
    mov rbp, rbx
    mov rsi, rbx
    mov rdi, rbx
    mov r12, rbx
    mov r13, rbx
    mov r14, rbx
    mov r15, rbx
    pcmpeqd xmm6, xmm6
    pcmpeqd xmm7, xmm7
    pcmpeqd xmm8, xmm8
    pcmpeqd xmm9, xmm9
    pcmpeqd xmm10, xmm10
    pcmpeqd xmm11, xmm11
    pcmpeqd xmm12, xmm12
    pcmpeqd xmm13, xmm13
    pcmpeqd xmm14, xmm14
    pcmpeqd xmm15, xmm15
    call thrower_c
    nop

    movaps xmm6, [rsp + 20h]
    movaps xmm7, [rsp + 30h]
    movaps xmm8, [rsp + 40h]
    movaps xmm9, [rsp + 50h]
    movaps xmm10, [rsp + 60h]
    movaps xmm11, [rsp + 70h]
    movaps xmm12, [rsp + 80h]
    movaps xmm13, [rsp + 90h]
    movaps xmm14, [rsp + 0a0h]
    movaps xmm15, [rsp + 0b0h]
    add rsp, 0c8h
    pop r15
    pop r14
    pop r13
    pop r12
    pop rdi
    pop rsi
    pop rbp
    pop rbx
    ret
clobber_and_throw endp
_TEXT ends
end
