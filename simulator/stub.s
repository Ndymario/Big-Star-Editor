@ Runs in place of one call in the game's main loop, from the unused end of ITCM, and then makes the call it replaced.
@ Between the two it does what the mailbox's flag says, until the editor clears it: 1 makes the call the mailbox holds,
@ leaves its result there and sets 2, which waits. So the game stands still at a known point while it is changed.
@ `stub` in main.cpp is this file assembled for ARMv5TE at 0x01ffffa0.
.arm
push {r4-r7,lr}
ldr r4,mailbox
1: ldr r5,[r4,#72]          @ the flag
cmp r5,#1
blo 3f
bne 1b
sub sp,sp,#52
mov r7,#48
2: ldr r5,[r4,r7]           @ thirteen arguments for the stack
str r5,[sp,r7]
subs r7,r7,#4
bpl 2b
add r6,r4,#52
ldmia r6,{r0-r3,r12}        @ four for registers, and the function
blx r12
add sp,sp,#52
str r0,[r4,#76]
mov r5,#2
str r5,[r4,#72]
b 1b
3: pop {r4-r7,lr}
ldr pc,next
next: .word 0x020132a0
mailbox: .word 0x027ff000
