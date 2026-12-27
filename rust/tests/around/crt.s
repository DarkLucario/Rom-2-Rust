.syntax unified
.section .init,"ax"
.arm
.global _start
_start: b start
.space 0xbc
start: mov r0,#0x12
 msr cpsr_c,r0
 ldr sp,=0x3007fa0
 mov r0,#0x1f
 msr cpsr_c,r0
 ldr sp,=0x3007e00
 ldr r1,=0x3007ffc
 ldr r0,=irq
 str r0,[r1]
 ldr r1,=AgbMain
 bx r1
irq: mov r3,#0x4000000
 mov r2,#1
 add r1,r3,#0x200
 strh r2,[r1,#2]
 ldr r1,=0x3007ff8
 strh r2,[r1]
 ldr r1,=gIntrTable
 ldr r1,[r1,#16]
 bx r1
.pool
.thumb
.global VBlankIntrWait, CpuSet, SoftReset
.type SoftReset, %function
.thumb_func
SoftReset: movs r0,#255
 swi 1
 swi 0
.type VBlankIntrWait, %function
.type CpuSet, %function
.thumb_func
VBlankIntrWait: movs r2,#0
 swi 5
 bx lr
.thumb_func
CpuSet: swi 11
 bx lr
