@ Runs in place of one call in the game's main loop, from the unused end of ITCM. When the editor has left a level in the
@ mailbox, it asks the game for that level, with the arguments the mailbox holds, and then makes the call it replaced.
@ `stub` in main.cpp is this file assembled for ARMv5TE at 0x01ffffa0.
.arm
push {r4-r11,lr}
ldr r4,mailbox
ldr r5,[r4]
cmp r5,#0
beq 1f
mov r5,#0
str r5,[r4],#4
sub sp,sp,#52
ldmia r4!,{r5-r11}
stmia sp,{r5-r11}
ldmia r4!,{r5-r10}
add r11,sp,#28
stmia r11,{r5-r10}
ldmia r4,{r0-r3}
bl load_level           @ 0x0200696c
add sp,sp,#52
1: pop {r4-r11,lr}
ldr r12,next
bx r12
next: .word 0x020132a0
mailbox: .word 0x027ff000
