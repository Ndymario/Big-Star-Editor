// Written by Big Star Editor: the save patch of the world map module, for the USA game.
// With it a world holds up to 50 nodes and 60 paths, not 25 and 30. Experimental.
//
// The game keeps one flag byte for each node and each path of a world in the save file,
// 25 and 30 to a world. Those stay where they are, so a save made without this patch still
// loads and the game without it still reads a save made with it. The flags of nodes 25 to 49
// and paths 30 to 59 are kept in this module and saved in three blocks of the save chip that
// the game leaves unused, one for each save file.
//
// Every word this file replaces is listed by its address; the editor checks the game's own
// words there before it adds the file to a project.
// check: 0x66A5E004

#define BIGSTAR_WM_SAVE        0x02088BDC   // the save file in memory
#define BIGSTAR_WM_NODES       25           // nodes of a world in the save file
#define BIGSTAR_WM_PATHS       30
#define BIGSTAR_WM_MORE_NODES  25           // nodes of a world kept here
#define BIGSTAR_WM_MORE_PATHS  30
#define BIGSTAR_WM_KEPT        440          // 8 worlds of both

// 1. A world's row of flags is found by multiplying the world by 64, not by 25 or 30.

ncp_over(0x020066BC)
	.word 0xE0813302	// add r3, r1, r2, lsl #6
ncp_endover()
ncp_over(0x02012A80)
	.word 0xE0832300	// add r2, r3, r0, lsl #6
ncp_endover()
ncp_over(0x02012AA0)
	.word 0xE08CC300	// add r12, r12, r0, lsl #6
ncp_endover()
ncp_over(0x0201ECC0)
	.word 0xE083130C	// add r1, r3, r12, lsl #6
ncp_endover()
ncp_over(0x0215ECD8, 54)
	.word 0xE0820303	// add r0, r2, r3, lsl #6
ncp_endover()
ncp_over(0x020CDAEC, 8)
	.word 0xE0832300	// add r2, r3, r0, lsl #6
ncp_endover()
ncp_over(0x020CDD40, 8)
	.word 0xE083E305	// add lr, r3, r5, lsl #6
ncp_endover()
ncp_over(0x020CDE20, 8)
	.word 0xE081C304	// add r12, r1, r4, lsl #6
ncp_endover()
ncp_over(0x020CDEFC, 8)
	.word 0xE081C304	// add r12, r1, r4, lsl #6
ncp_endover()
ncp_over(0x020CDFF4, 8)
	.word 0xE083C30B	// add r12, r3, r11, lsl #6
ncp_endover()
ncp_over(0x020CF6A8, 8)
	.word 0xE0821300	// add r1, r2, r0, lsl #6
ncp_endover()
ncp_over(0x020D24FC, 8)
	.word 0xE0820303	// add r0, r2, r3, lsl #6
ncp_endover()
ncp_over(0x020D251C, 8)
	.word 0xE0825303	// add r5, r2, r3, lsl #6
ncp_endover()
ncp_over(0x020D26DC, 8)
	.word 0xE0805303	// add r5, r0, r3, lsl #6
ncp_endover()
ncp_over(0x020D26E0, 8)
	.word 0xE0804303	// add r4, r0, r3, lsl #6
ncp_endover()
ncp_over(0x020D2A44, 8)
	.word 0xE082130C	// add r1, r2, r12, lsl #6
ncp_endover()
ncp_over(0x020D3EFC, 8)
	.word 0xE0833301	// add r3, r3, r1, lsl #6
ncp_endover()
ncp_over(0x020D4D74, 8)
	.word 0xE0853302	// add r3, r5, r2, lsl #6
ncp_endover()
ncp_over(0x020D4DCC, 8)
	.word 0xE085C302	// add r12, r5, r2, lsl #6
ncp_endover()
ncp_over(0x020D6714, 8)
	.word 0xE0856307	// add r6, r5, r7, lsl #6
ncp_endover()
ncp_over(0x020D6C58, 8)
	.word 0xE0810302	// add r0, r1, r2, lsl #6
ncp_endover()
ncp_over(0x020D9104, 8)
	.word 0xE0842301	// add r2, r4, r1, lsl #6
ncp_endover()
ncp_over(0x020D9190, 8)
	.word 0xE1A01300	// mov r1, r0, lsl #6
ncp_endover()
ncp_over(0x020DA9D0, 8)
	.word 0xE0822305	// add r2, r2, r5, lsl #6
ncp_endover()
ncp_over(0x020DB118, 8)
	.word 0xE0821303	// add r1, r2, r3, lsl #6
ncp_endover()
ncp_over(0x020DC3D0, 8)
	.word 0xE082C303	// add r12, r2, r3, lsl #6
ncp_endover()
ncp_over(0x020E2214, 8)
	.word 0xE08CC303	// add r12, r12, r3, lsl #6
ncp_endover()
ncp_over(0x020E2240, 8)
	.word 0xE08CC303	// add r12, r12, r3, lsl #6
ncp_endover()
ncp_over(0x020E2274, 8)
	.word 0xE08CC303	// add r12, r12, r3, lsl #6
ncp_endover()
ncp_over(0x020E22A0, 8)
	.word 0xE08CC303	// add r12, r12, r3, lsl #6
ncp_endover()
ncp_over(0x020E2304, 8)
	.word 0xE083030C	// add r0, r3, r12, lsl #6
ncp_endover()
ncp_over(0x020E2338, 8)
	.word 0xE083030C	// add r0, r3, r12, lsl #6
ncp_endover()
ncp_over(0x020CFC5C, 8)
	.word 0xE2811040	// add r1, r1, #64
ncp_endover()

// 2. Each read or write of a flag goes through the table of where every flag is kept.

	.text
	.arm
	.balign 4
ncp_jump(0x020066D0)
bigstar_wm_020066d0:
	ldr	r1, bigstar_wm_020066d0_k
	add	r1, r1, r3, lsl #2
	ldr	r1, [r1, r2, lsl #2]
	ldrb	r1, [r1]
	b	0x020066D4
bigstar_wm_020066d0_k:
	.word	bigstar_wm_node_places - 4 * 0x02088C4C

ncp_jump(0x020066D8)
bigstar_wm_020066d8:
	push	{r0}
	ldr	r0, bigstar_wm_020066d8_k
	add	r0, r0, r3, lsl #2
	ldr	r0, [r0, r2, lsl #2]
	strb	r1, [r0]
	pop	{r0}
	b	0x020066DC
bigstar_wm_020066d8_k:
	.word	bigstar_wm_node_places - 4 * 0x02088C4C

ncp_jump(0x02012A84)
bigstar_wm_02012a84:
	ldr	r0, bigstar_wm_02012a84_k
	add	r0, r0, r1, lsl #2
	ldr	r0, [r0, r2, lsl #2]
	ldrb	r0, [r0]
	b	0x02012A88
bigstar_wm_02012a84_k:
	.word	bigstar_wm_node_places - 4 * 0x02088C4C

ncp_jump(0x02012AA4)
bigstar_wm_02012aa4:
	ldr	r3, bigstar_wm_02012aa4_k
	add	r3, r3, r12, lsl #2
	ldr	r3, [r3, r1, lsl #2]
	ldrb	r3, [r3]
	b	0x02012AA8
bigstar_wm_02012aa4_k:
	.word	bigstar_wm_node_places - 4 * 0x02088C4C

ncp_jump(0x02012AB0)
bigstar_wm_02012ab0:
	push	{r2}
	ldr	r2, bigstar_wm_02012ab0_k
	add	r2, r2, r12, lsl #2
	ldr	r2, [r2, r1, lsl #2]
	strb	r0, [r2]
	pop	{r2}
	b	0x02012AB4
bigstar_wm_02012ab0_k:
	.word	bigstar_wm_node_places - 4 * 0x02088C4C

ncp_jump(0x0201ECCC)
bigstar_wm_0201eccc:
	push	{r0}
	ldr	r0, bigstar_wm_0201eccc_k
	add	r0, r0, r2, lsl #2
	ldr	r0, [r0, r1, lsl #2]
	ldrb	r1, [r0]
	pop	{r0}
	b	0x0201ECD0
bigstar_wm_0201eccc_k:
	.word	bigstar_wm_node_places - 4 * 0x02088C4C

ncp_jump(0x0215ECE8, 54)
bigstar_wm_0215ece8:
	push	{r1}
	ldr	r1, bigstar_wm_0215ece8_k
	add	r1, r1, r2, lsl #2
	ldr	r1, [r1, r0, lsl #2]
	ldrb	r0, [r1]
	pop	{r1}
	b	0x0215ECEC
bigstar_wm_0215ece8_k:
	.word	bigstar_wm_node_places - 4 * 0x02088C4C

ncp_jump(0x020CDB00, 8)
bigstar_wm_020cdb00:
	push	{r1}
	ldr	r1, bigstar_wm_020cdb00_k
	ldr	r1, [r1, r0, lsl #2]
	ldrb	r0, [r1]
	pop	{r1}
	b	0x020CDB04
bigstar_wm_020cdb00_k:
	.word	bigstar_wm_node_places - 4 * 0x02088BDC

ncp_jump(0x020CDD54, 8)
bigstar_wm_020cdd54:
	push	{r0}
	ldr	r0, bigstar_wm_020cdd54_k
	ldr	r0, [r0, r3, lsl #2]
	ldrb	r3, [r0]
	pop	{r0}
	b	0x020CDD58
bigstar_wm_020cdd54_k:
	.word	bigstar_wm_path_places - 4 * 0x02088BDC

ncp_jump(0x020CDE34, 8)
bigstar_wm_020cde34:
	push	{r0}
	ldr	r0, bigstar_wm_020cde34_k
	ldr	r0, [r0, r10, lsl #2]
	ldrb	r10, [r0]
	pop	{r0}
	b	0x020CDE38
bigstar_wm_020cde34_k:
	.word	bigstar_wm_node_places - 4 * 0x02088BDC

ncp_jump(0x020CDE58, 8)
bigstar_wm_020cde58:
	push	{r0}
	ldr	r0, bigstar_wm_020cde58_k
	ldr	r0, [r0, r10, lsl #2]
	ldrb	r10, [r0]
	pop	{r0}
	b	0x020CDE5C
bigstar_wm_020cde58_k:
	.word	bigstar_wm_node_places - 4 * 0x02088BDC

ncp_jump(0x020CDF10, 8)
bigstar_wm_020cdf10:
	push	{r0}
	ldr	r0, bigstar_wm_020cdf10_k
	ldr	r0, [r0, r10, lsl #2]
	ldrb	r10, [r0]
	pop	{r0}
	b	0x020CDF14
bigstar_wm_020cdf10_k:
	.word	bigstar_wm_path_places - 4 * 0x02088BDC

ncp_jump(0x020CE00C, 8)
bigstar_wm_020ce00c:
	push	{r0}
	ldr	r0, bigstar_wm_020ce00c_k
	ldr	r0, [r0, r3, lsl #2]
	ldrb	r3, [r0]
	pop	{r0}
	b	0x020CE010
bigstar_wm_020ce00c_k:
	.word	bigstar_wm_node_places - 4 * 0x02088BDC

ncp_jump(0x020CF6B0, 8)
bigstar_wm_020cf6b0:
	push	{r2}
	ldr	r2, bigstar_wm_020cf6b0_k
	add	r2, r2, r0, lsl #2
	ldr	r2, [r2, r1, lsl #2]
	ldrb	r0, [r2]
	pop	{r2}
	b	0x020CF6B4
bigstar_wm_020cf6b0_k:
	.word	bigstar_wm_node_places - 4 * 0x02088C4C

ncp_jump(0x020CFC2C, 8)
bigstar_wm_020cfc2c:
	bhi	0x020CFC30
	ldr	r7, bigstar_wm_020cfc2c_k
	ldr	r7, [r7, r11, lsl #2]
	ldrb	r7, [r7]
	b	0x020CFC30
bigstar_wm_020cfc2c_k:
	.word	bigstar_wm_node_places - 4 * 0x02088BDC

ncp_jump(0x020CFC34, 8)
bigstar_wm_020cfc34:
	bhi	0x020CFC38
	push	{r0}
	ldr	r0, bigstar_wm_020cfc34_k
	ldr	r0, [r0, r11, lsl #2]
	strb	r7, [r0]
	pop	{r0}
	b	0x020CFC38
bigstar_wm_020cfc34_k:
	.word	bigstar_wm_node_places - 4 * 0x02088BDC

ncp_jump(0x020D255C, 8)
bigstar_wm_020d255c:
	push	{r0}
	ldr	r0, bigstar_wm_020d255c_k
	ldr	r0, [r0, r1, lsl #2]
	ldrb	r1, [r0]
	pop	{r0}
	b	0x020D2560
bigstar_wm_020d255c_k:
	.word	bigstar_wm_node_places - 4 * 0x02088BDC

ncp_jump(0x020D2588, 8)
bigstar_wm_020d2588:
	push	{r0}
	ldr	r0, bigstar_wm_020d2588_k
	ldr	r0, [r0, r3, lsl #2]
	ldrb	r3, [r0]
	pop	{r0}
	b	0x020D258C
bigstar_wm_020d2588_k:
	.word	bigstar_wm_path_places - 4 * 0x02088BDC

ncp_jump(0x020D2748, 8)
bigstar_wm_020d2748:
	push	{r1}
	ldr	r1, bigstar_wm_020d2748_k
	ldr	r1, [r1, r0, lsl #2]
	ldrb	r0, [r1]
	pop	{r1}
	b	0x020D274C
bigstar_wm_020d2748_k:
	.word	bigstar_wm_node_places - 4 * 0x02088BDC

ncp_jump(0x020D2820, 8)
bigstar_wm_020d2820:
	push	{r0}
	ldr	r0, bigstar_wm_020d2820_k
	ldr	r0, [r0, r2, lsl #2]
	ldrb	r2, [r0]
	pop	{r0}
	b	0x020D2824
bigstar_wm_020d2820_k:
	.word	bigstar_wm_node_places - 4 * 0x02088BDC

ncp_jump(0x020D2890, 8)
bigstar_wm_020d2890:
	push	{r0}
	ldr	r0, bigstar_wm_020d2890_k
	ldr	r0, [r0, r3, lsl #2]
	ldrb	r3, [r0]
	pop	{r0}
	b	0x020D2894
bigstar_wm_020d2890_k:
	.word	bigstar_wm_path_places - 4 * 0x02088BDC

ncp_jump(0x020D2A48, 8)
bigstar_wm_020d2a48:
	push	{r2}
	ldr	r2, bigstar_wm_020d2a48_k
	add	r2, r2, r0, lsl #2
	ldr	r2, [r2, r1, lsl #2]
	ldrb	r0, [r2]
	pop	{r2}
	b	0x020D2A4C
bigstar_wm_020d2a48_k:
	.word	bigstar_wm_node_places - 4 * 0x02088C4C

ncp_jump(0x020D3F08, 8)
bigstar_wm_020d3f08:
	ldr	r0, bigstar_wm_020d3f08_k
	add	r0, r0, r3, lsl #2
	ldr	r0, [r0, r1, lsl #2]
	ldrb	r0, [r0]
	b	0x020D3F0C
bigstar_wm_020d3f08_k:
	.word	bigstar_wm_path_places - 4 * 0x02088D14

ncp_jump(0x020D3F10, 8)
bigstar_wm_020d3f10:
	push	{r2}
	ldr	r2, bigstar_wm_020d3f10_k
	add	r2, r2, r3, lsl #2
	ldr	r2, [r2, r1, lsl #2]
	strb	r0, [r2]
	pop	{r2}
	b	0x020D3F14
bigstar_wm_020d3f10_k:
	.word	bigstar_wm_path_places - 4 * 0x02088D14

ncp_jump(0x020D4D80, 8)
bigstar_wm_020d4d80:
	push	{r0}
	ldr	r0, bigstar_wm_020d4d80_k
	ldr	r0, [r0, r2, lsl #2]
	ldrb	r2, [r0]
	pop	{r0}
	b	0x020D4D84
bigstar_wm_020d4d80_k:
	.word	bigstar_wm_path_places - 4 * 0x02088BDC

ncp_jump(0x020D4DD8, 8)
bigstar_wm_020d4dd8:
	ldr	r4, bigstar_wm_020d4dd8_k
	ldr	r4, [r4, r5, lsl #2]
	ldrb	r4, [r4]
	b	0x020D4DDC
bigstar_wm_020d4dd8_k:
	.word	bigstar_wm_path_places - 4 * 0x02088BDC

ncp_jump(0x020D4DEC, 8)
bigstar_wm_020d4dec:
	beq	0x020D4DF0
	push	{r0}
	ldr	r0, bigstar_wm_020d4dec_k
	ldr	r0, [r0, r5, lsl #2]
	strb	r2, [r0]
	pop	{r0}
	b	0x020D4DF0
bigstar_wm_020d4dec_k:
	.word	bigstar_wm_path_places - 4 * 0x02088BDC

ncp_jump(0x020D4DF0, 8)
bigstar_wm_020d4df0:
	beq	0x020D4DF4
	ldr	r2, bigstar_wm_020d4df0_k
	ldr	r2, [r2, r5, lsl #2]
	ldrb	r2, [r2]
	b	0x020D4DF4
bigstar_wm_020d4df0_k:
	.word	bigstar_wm_path_places - 4 * 0x02088BDC

ncp_jump(0x020D4DF8, 8)
bigstar_wm_020d4df8:
	beq	0x020D4DFC
	push	{r0}
	ldr	r0, bigstar_wm_020d4df8_k
	ldr	r0, [r0, r5, lsl #2]
	strb	r2, [r0]
	pop	{r0}
	b	0x020D4DFC
bigstar_wm_020d4df8_k:
	.word	bigstar_wm_path_places - 4 * 0x02088BDC

ncp_jump(0x020D671C, 8)
bigstar_wm_020d671c:
	push	{r0}
	ldr	r0, bigstar_wm_020d671c_k
	ldr	r0, [r0, r6, lsl #2]
	ldrb	r6, [r0]
	pop	{r0}
	b	0x020D6720
bigstar_wm_020d671c_k:
	.word	bigstar_wm_path_places - 4 * 0x02088BDC

ncp_jump(0x020D6CDC, 8)
bigstar_wm_020d6cdc:
	push	{r1}
	ldr	r1, bigstar_wm_020d6cdc_k
	ldr	r1, [r1, r0, lsl #2]
	ldrb	r0, [r1]
	pop	{r1}
	b	0x020D6CE0
bigstar_wm_020d6cdc_k:
	.word	bigstar_wm_path_places - 4 * 0x02088BDC

ncp_jump(0x020D9148, 8)
bigstar_wm_020d9148:
	ldr	r2, bigstar_wm_020d9148_k
	ldr	r2, [r2, r3, lsl #2]
	ldrb	r2, [r2]
	b	0x020D914C
bigstar_wm_020d9148_k:
	.word	bigstar_wm_path_places - 4 * 0x02088BDC

ncp_jump(0x020D915C, 8)
bigstar_wm_020d915c:
	bne	0x020D9160
	push	{r0}
	ldr	r0, bigstar_wm_020d915c_k
	ldr	r0, [r0, r3, lsl #2]
	strb	r1, [r0]
	pop	{r0}
	b	0x020D9160
bigstar_wm_020d915c_k:
	.word	bigstar_wm_path_places - 4 * 0x02088BDC

ncp_jump(0x020D9278, 8)
bigstar_wm_020d9278:
	ldr	r0, bigstar_wm_020d9278_k
	ldr	r0, [r0, r1, lsl #2]
	ldrb	r0, [r0]
	b	0x020D927C
bigstar_wm_020d9278_k:
	.word	bigstar_wm_node_places - 4 * 0x02088BDC

ncp_jump(0x020D92A4, 8)
bigstar_wm_020d92a4:
	push	{r2}
	ldr	r2, bigstar_wm_020d92a4_k
	ldr	r2, [r2, r1, lsl #2]
	strb	r0, [r2]
	pop	{r2}
	b	0x020D92A8
bigstar_wm_020d92a4_k:
	.word	bigstar_wm_node_places - 4 * 0x02088BDC

ncp_jump(0x020D93F8, 8)
bigstar_wm_020d93f8:
	push	{r0}
	ldr	r0, bigstar_wm_020d93f8_k
	ldr	r0, [r0, r4, lsl #2]
	strb	r3, [r0]
	pop	{r0}
	b	0x020D93FC
bigstar_wm_020d93f8_k:
	.word	bigstar_wm_node_places - 4 * 0x02088BDC

ncp_jump(0x020D95E4, 8)
bigstar_wm_020d95e4:
	push	{r0}
	ldr	r0, bigstar_wm_020d95e4_k
	ldr	r0, [r0, r2, lsl #2]
	ldrb	r2, [r0]
	pop	{r0}
	b	0x020D95E8
bigstar_wm_020d95e4_k:
	.word	bigstar_wm_node_places - 4 * 0x02088BDC

ncp_jump(0x020D97A8, 8)
bigstar_wm_020d97a8:
	push	{r1}
	ldr	r1, bigstar_wm_020d97a8_k
	add	r1, r1, r2, lsl #2
	ldr	r1, [r1, r0, lsl #2]
	ldrb	r0, [r1]
	pop	{r1}
	b	0x020D97AC
bigstar_wm_020d97a8_k:
	.word	bigstar_wm_node_places - 4 * 0x02088C4C

ncp_jump(0x020D97B4, 8)
bigstar_wm_020d97b4:
	push	{r3}
	ldr	r3, bigstar_wm_020d97b4_k
	add	r3, r3, r2, lsl #2
	ldr	r3, [r3, r0, lsl #2]
	strb	r1, [r3]
	pop	{r3}
	b	0x020D97B8
bigstar_wm_020d97b4_k:
	.word	bigstar_wm_node_places - 4 * 0x02088C4C

ncp_jump(0x020D9880, 8)
bigstar_wm_020d9880:
	ldr	r7, bigstar_wm_020d9880_k
	ldr	r7, [r7, r8, lsl #2]
	ldrb	r7, [r7]
	b	0x020D9884
bigstar_wm_020d9880_k:
	.word	bigstar_wm_node_places - 4 * 0x02088BDC

ncp_jump(0x020D989C, 8)
bigstar_wm_020d989c:
	bne	0x020D98A0
	push	{r0}
	ldr	r0, bigstar_wm_020d989c_k
	ldr	r0, [r0, r8, lsl #2]
	strb	r3, [r0]
	pop	{r0}
	b	0x020D98A0
bigstar_wm_020d989c_k:
	.word	bigstar_wm_node_places - 4 * 0x02088BDC

ncp_jump(0x020D98E0, 8)
bigstar_wm_020d98e0:
	push	{r2}
	ldr	r2, bigstar_wm_020d98e0_k
	add	r2, r2, r0, lsl #2
	ldr	r2, [r2, r1, lsl #2]
	ldrb	r0, [r2]
	pop	{r2}
	b	0x020D98E4
bigstar_wm_020d98e0_k:
	.word	bigstar_wm_node_places - 4 * 0x02088C4C

ncp_jump(0x020D9950, 8)
bigstar_wm_020d9950:
	ldr	r3, bigstar_wm_020d9950_k
	ldr	r3, [r3, r10, lsl #2]
	ldrb	r3, [r3]
	b	0x020D9954
bigstar_wm_020d9950_k:
	.word	bigstar_wm_path_places - 4 * 0x02088BDC

ncp_jump(0x020D9960, 8)
bigstar_wm_020d9960:
	bne	0x020D9964
	push	{r1}
	ldr	r1, bigstar_wm_020d9960_k
	ldr	r1, [r1, r10, lsl #2]
	strb	r0, [r1]
	pop	{r1}
	b	0x020D9964
bigstar_wm_020d9960_k:
	.word	bigstar_wm_path_places - 4 * 0x02088BDC

ncp_jump(0x020D9A48, 8)
bigstar_wm_020d9a48:
	ldr	r3, bigstar_wm_020d9a48_k
	ldr	r3, [r3, r2, lsl #2]
	ldrb	r3, [r3]
	b	0x020D9A4C
bigstar_wm_020d9a48_k:
	.word	bigstar_wm_path_places - 4 * 0x02088BDC

ncp_jump(0x020D9A7C, 8)
bigstar_wm_020d9a7c:
	ldr	r1, bigstar_wm_020d9a7c_k
	ldr	r1, [r1, r2, lsl #2]
	ldrb	r1, [r1]
	b	0x020D9A80
bigstar_wm_020d9a7c_k:
	.word	bigstar_wm_path_places - 4 * 0x02088BDC

ncp_jump(0x020D9A8C, 8)
bigstar_wm_020d9a8c:
	beq	0x020D9A90
	push	{r1}
	ldr	r1, bigstar_wm_020d9a8c_k
	ldr	r1, [r1, r2, lsl #2]
	strb	r0, [r1]
	pop	{r1}
	b	0x020D9A90
bigstar_wm_020d9a8c_k:
	.word	bigstar_wm_path_places - 4 * 0x02088BDC

ncp_jump(0x020D9BB0, 8)
bigstar_wm_020d9bb0:
	push	{r1}
	ldr	r1, bigstar_wm_020d9bb0_k
	ldr	r1, [r1, r0, lsl #2]
	ldrb	r0, [r1]
	pop	{r1}
	b	0x020D9BB4
bigstar_wm_020d9bb0_k:
	.word	bigstar_wm_path_places - 4 * 0x02088BDC

ncp_jump(0x020DA9D8, 8)
bigstar_wm_020da9d8:
	push	{r0}
	ldr	r0, bigstar_wm_020da9d8_k
	add	r0, r0, r1, lsl #2
	ldr	r0, [r0, r2, lsl #2]
	ldrb	r2, [r0]
	pop	{r0}
	b	0x020DA9DC
bigstar_wm_020da9d8_k:
	.word	bigstar_wm_path_places - 4 * 0x02088D14

ncp_jump(0x020DB120, 8)
bigstar_wm_020db120:
	ldr	r0, bigstar_wm_020db120_k
	add	r0, r0, r2, lsl #2
	ldr	r0, [r0, r1, lsl #2]
	ldrb	r0, [r0]
	b	0x020DB124
bigstar_wm_020db120_k:
	.word	bigstar_wm_path_places - 4 * 0x02088D14

ncp_jump(0x020DC3E0, 8)
bigstar_wm_020dc3e0:
	push	{r0}
	ldr	r0, bigstar_wm_020dc3e0_k
	ldr	r0, [r0, r2, lsl #2]
	ldrb	r2, [r0]
	pop	{r0}
	b	0x020DC3E4
bigstar_wm_020dc3e0_k:
	.word	bigstar_wm_path_places - 4 * 0x02088BDC

ncp_jump(0x020E221C, 8)
bigstar_wm_020e221c:
	ldr	r0, bigstar_wm_020e221c_k
	add	r0, r0, r12, lsl #2
	ldr	r0, [r0, r1, lsl #2]
	ldrb	r0, [r0]
	b	0x020E2220
bigstar_wm_020e221c_k:
	.word	bigstar_wm_node_places - 4 * 0x02088C4C

ncp_jump(0x020E2224, 8)
bigstar_wm_020e2224:
	push	{r2}
	ldr	r2, bigstar_wm_020e2224_k
	add	r2, r2, r12, lsl #2
	ldr	r2, [r2, r1, lsl #2]
	strb	r0, [r2]
	pop	{r2}
	b	0x020E2228
bigstar_wm_020e2224_k:
	.word	bigstar_wm_node_places - 4 * 0x02088C4C

ncp_jump(0x020E2248, 8)
bigstar_wm_020e2248:
	ldr	r0, bigstar_wm_020e2248_k
	add	r0, r0, r12, lsl #2
	ldr	r0, [r0, r1, lsl #2]
	ldrb	r0, [r0]
	b	0x020E224C
bigstar_wm_020e2248_k:
	.word	bigstar_wm_node_places - 4 * 0x02088C4C

ncp_jump(0x020E2250, 8)
bigstar_wm_020e2250:
	push	{r2}
	ldr	r2, bigstar_wm_020e2250_k
	add	r2, r2, r12, lsl #2
	ldr	r2, [r2, r1, lsl #2]
	strb	r0, [r2]
	pop	{r2}
	b	0x020E2254
bigstar_wm_020e2250_k:
	.word	bigstar_wm_node_places - 4 * 0x02088C4C

ncp_jump(0x020E227C, 8)
bigstar_wm_020e227c:
	ldr	r0, bigstar_wm_020e227c_k
	add	r0, r0, r12, lsl #2
	ldr	r0, [r0, r1, lsl #2]
	ldrb	r0, [r0]
	b	0x020E2280
bigstar_wm_020e227c_k:
	.word	bigstar_wm_node_places - 4 * 0x02088C4C

ncp_jump(0x020E2284, 8)
bigstar_wm_020e2284:
	push	{r2}
	ldr	r2, bigstar_wm_020e2284_k
	add	r2, r2, r12, lsl #2
	ldr	r2, [r2, r1, lsl #2]
	strb	r0, [r2]
	pop	{r2}
	b	0x020E2288
bigstar_wm_020e2284_k:
	.word	bigstar_wm_node_places - 4 * 0x02088C4C

ncp_jump(0x020E22A8, 8)
bigstar_wm_020e22a8:
	ldr	r0, bigstar_wm_020e22a8_k
	add	r0, r0, r12, lsl #2
	ldr	r0, [r0, r1, lsl #2]
	ldrb	r0, [r0]
	b	0x020E22AC
bigstar_wm_020e22a8_k:
	.word	bigstar_wm_node_places - 4 * 0x02088C4C

ncp_jump(0x020E22B0, 8)
bigstar_wm_020e22b0:
	push	{r2}
	ldr	r2, bigstar_wm_020e22b0_k
	add	r2, r2, r12, lsl #2
	ldr	r2, [r2, r1, lsl #2]
	strb	r0, [r2]
	pop	{r2}
	b	0x020E22B4
bigstar_wm_020e22b0_k:
	.word	bigstar_wm_node_places - 4 * 0x02088C4C

ncp_jump(0x020E230C, 8)
bigstar_wm_020e230c:
	push	{r2}
	ldr	r2, bigstar_wm_020e230c_k
	add	r2, r2, r1, lsl #2
	ldr	r2, [r2, r0, lsl #2]
	ldrb	r0, [r2]
	pop	{r2}
	b	0x020E2310
bigstar_wm_020e230c_k:
	.word	bigstar_wm_node_places - 4 * 0x02088C4C

ncp_jump(0x020E2340, 8)
bigstar_wm_020e2340:
	push	{r2}
	ldr	r2, bigstar_wm_020e2340_k
	add	r2, r2, r1, lsl #2
	ldr	r2, [r2, r0, lsl #2]
	ldrb	r0, [r2]
	pop	{r2}
	b	0x020E2344
bigstar_wm_020e2340_k:
	.word	bigstar_wm_node_places - 4 * 0x02088C4C

// 3. The world map keeps three lists of its own, one entry a node or a path. They move to the
//    end of the object, which is made that much larger.

ncp_over(0x020DB200, 8)
	.word 0x0000253C	// the size of the world map object
ncp_endover()
ncp_over(0x020D99BC, 8)
	.word 0xE352003C	// cmp r2, #60
ncp_endover()
ncp_over(0x020D23F8, 8)
	.word 0xE590233C	// each path's part of the model
ncp_endover()
ncp_over(0x020D99B8, 8)
	.word 0xE580133C	// each path's part of the model
ncp_endover()
ncp_over(0x020D9A34, 8)
	.word 0xE581033C	// each path's part of the model
ncp_endover()
ncp_over(0x020D2408, 8)
	.word 0xE590243C	// how solid each path is drawn
ncp_endover()
ncp_over(0x020D241C, 8)
	.word 0xE590043C	// how solid each path is drawn
ncp_endover()
ncp_over(0x020D4DA0, 8)
	.word 0x1582543C	// how solid each path is drawn
ncp_endover()
ncp_over(0x020D9A54, 8)
	.word 0x1581743C	// how solid each path is drawn
ncp_endover()
ncp_over(0x020D9A74, 8)
	.word 0x1581B43C	// how solid each path is drawn
ncp_endover()
ncp_over(0x020D9A78, 8)
	.word 0x0581643C	// how solid each path is drawn
ncp_endover()
ncp_over(0x020D25AC, 8)
	.word 0xE5D112FC	// which dot each node shows
ncp_endover()
ncp_over(0x020D2760, 8)
	.word 0x15C102FC	// which dot each node shows
ncp_endover()
ncp_over(0x020D2770, 8)
	.word 0x05C102FC	// which dot each node shows
ncp_endover()
ncp_over(0x020D27A4, 8)
	.word 0xE5C0B2FC	// which dot each node shows
ncp_endover()
ncp_over(0x020D2814, 8)
	.word 0xE5C102FC	// which dot each node shows
ncp_endover()
ncp_over(0x020D2858, 8)
	.word 0x95C102FC	// which dot each node shows
ncp_endover()
ncp_over(0x020D286C, 8)
	.word 0xE5C102FC	// which dot each node shows
ncp_endover()
ncp_over(0x020D28E4, 8)
	.word 0xE5D112FC	// which dot each node shows
ncp_endover()
ncp_over(0x020D295C, 8)
	.word 0xE5C092FC	// which dot each node shows
ncp_endover()
ncp_over(0x020D7D8C, 8)
	.word 0xE5D012FC	// which dot each node shows
ncp_endover()
// 4. The flags kept here are read, written and cleared with the save file they belong to.

	.text
	.arm
	.balign 4

// The block of the save chip for a save file's extra flags, from the block of the file itself.
// Returns "equal" when r2 was a save file's block.
bigstar_wm_block:
	cmp	r2, #2
	moveq	r2, #18
	bxeq	lr
	cmp	r2, #7
	moveq	r2, #22
	bxeq	lr
	cmp	r2, #12
	moveq	r2, #26
	bx	lr

bigstar_wm_clear:
	ldr	r0, =bigstar_wm_more
	mov	r1, #BIGSTAR_WM_KEPT
	mov	r2, #0
1:	subs	r1, r1, #1
	strb	r2, [r0, r1]
	bne	1b
	bx	lr

// Copies the extra flags from r0 to r1.
bigstar_wm_copy:
	mov	r2, #BIGSTAR_WM_KEPT
1:	subs	r2, r2, #1
	ldrb	r3, [r0, r2]
	strb	r3, [r1, r2]
	bne	1b
	bx	lr

// Reading a save file: its extra flags are read first. A block that is missing or damaged
// means that nothing past the old limits is open, never that the save is bad.
ncp_jump(0x0204C114)
bigstar_wm_read:
	cmp	r1, #584
	bne	2f
	push	{r0-r3, lr}
	bl	bigstar_wm_block
	bne	1f
	ldr	r0, =bigstar_wm_more
	mov	r1, #BIGSTAR_WM_KEPT
	bl	0x0204C114
	cmp	r0, #0
	blne	bigstar_wm_clear
1:	pop	{r0-r3, lr}
2:	push	{r4-r11, lr}
	b	0x0204C118

// Writing a save file: its extra flags are written first.
ncp_jump(0x0204C568)
bigstar_wm_write:
	cmp	r1, #584
	bne	2f
	push	{r0-r3, lr}
	bl	bigstar_wm_block
	bne	1f
	ldr	r0, =bigstar_wm_more
	mov	r1, #BIGSTAR_WM_KEPT
	bl	0x0204C568
1:	pop	{r0-r3, lr}
2:	push	{r4-r9, lr}
	b	0x0204C56C

// A save file made empty has no extra flags either.
ncp_jump(0x02012F9C)
bigstar_wm_reset:
	push	{r0, lr}
	bl	bigstar_wm_clear
	pop	{r0, lr}
	push	{r4, lr}
	b	0x02012FA0

// The file select screen reads all three files to describe them, then puts back the one that
// was loaded. The extra flags are put back with it.
ncp_jump(0x02012ABC)
bigstar_wm_keep:
	push	{r0, lr}
	ldr	r0, =bigstar_wm_more
	ldr	r1, =bigstar_wm_kept
	bl	bigstar_wm_copy
	pop	{r0, lr}
	push	{r4-r11, lr}
	b	0x02012AC0

ncp_jump(0x02012D50)
bigstar_wm_put_back:
	ldr	r0, =bigstar_wm_kept
	ldr	r1, =bigstar_wm_more
	bl	bigstar_wm_copy
	pop	{r4-r11, pc}

	.ltorg

// Where each flag is kept: 8 worlds of 64 places. The first 25 or 30 of a world are in the
// save file, the next 25 or 30 here, and the rest is one byte that nothing reads.
.macro bigstar_wm_places old, olds, more, mores
	.set	bigstar_wm_world, 0
	.rept	8
	.set	bigstar_wm_entry, 0
	.rept	64
	.if	bigstar_wm_entry < \olds
	.word	\old + bigstar_wm_world * \olds + bigstar_wm_entry
	.elseif	bigstar_wm_entry < \olds + \mores
	.word	\more + bigstar_wm_world * \mores + bigstar_wm_entry - \olds
	.else
	.word	bigstar_wm_none
	.endif
	.set	bigstar_wm_entry, bigstar_wm_entry + 1
	.endr
	.set	bigstar_wm_world, bigstar_wm_world + 1
	.endr
.endm

	.section .rodata
	.balign 4
bigstar_wm_node_places:
	bigstar_wm_places BIGSTAR_WM_SAVE + 0x70, BIGSTAR_WM_NODES, bigstar_wm_more, BIGSTAR_WM_MORE_NODES
bigstar_wm_path_places:
	bigstar_wm_places BIGSTAR_WM_SAVE + 0x138, BIGSTAR_WM_PATHS, bigstar_wm_more + 8 * BIGSTAR_WM_MORE_NODES, BIGSTAR_WM_MORE_PATHS

	.data
	.balign 4
bigstar_wm_more:
	.fill	BIGSTAR_WM_KEPT, 1, 0
bigstar_wm_kept:
	.fill	BIGSTAR_WM_KEPT, 1, 0
bigstar_wm_none:
	.fill	4, 1, 0
