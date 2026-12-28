; Project-owned input for DXIL opcode 99. Assemble this module with the
; DirectX Shader Compiler IDxcAssembler::AssembleToContainer.
; The combined operation must finish the triangle and detach the next
; vertex. HLSL compilation normally emits separate operations here.
target datalayout = "e-m:e-p:32:32-i1:32-i8:32-i16:32-i32:32-i64:64-f16:32-f32:32-f64:64-n8:16:32:64"
target triple = "dxil-ms-dx"

define void @Finish() {
  %left = call float @dx.op.loadInput.f32(i32 4, i32 0, i32 0, i8 0, i32 0)
  call void @dx.op.storeOutput.f32(i32 5, i32 0, i32 0, i8 0, float %left)
  call void @dx.op.storeOutput.f32(i32 5, i32 0, i32 0, i8 1, float -8.750000e-01)
  call void @dx.op.storeOutput.f32(i32 5, i32 0, i32 0, i8 2, float 5.000000e-01)
  call void @dx.op.storeOutput.f32(i32 5, i32 0, i32 0, i8 3, float 1.000000e+00)
  call void @dx.op.emitStream(i32 97, i8 0)

  call void @dx.op.storeOutput.f32(i32 5, i32 0, i32 0, i8 0, float %left)
  call void @dx.op.storeOutput.f32(i32 5, i32 0, i32 0, i8 1, float -5.000000e-01)
  call void @dx.op.storeOutput.f32(i32 5, i32 0, i32 0, i8 2, float 5.000000e-01)
  call void @dx.op.storeOutput.f32(i32 5, i32 0, i32 0, i8 3, float 1.000000e+00)
  call void @dx.op.emitStream(i32 97, i8 0)

  call void @dx.op.storeOutput.f32(i32 5, i32 0, i32 0, i8 0, float 2.500000e-01)
  call void @dx.op.storeOutput.f32(i32 5, i32 0, i32 0, i8 1, float -8.750000e-01)
  call void @dx.op.storeOutput.f32(i32 5, i32 0, i32 0, i8 2, float 5.000000e-01)
  call void @dx.op.storeOutput.f32(i32 5, i32 0, i32 0, i8 3, float 1.000000e+00)
  call void @dx.op.emitThenCutStream(i32 99, i8 0)

  call void @dx.op.storeOutput.f32(i32 5, i32 0, i32 0, i8 0, float 2.500000e-01)
  call void @dx.op.storeOutput.f32(i32 5, i32 0, i32 0, i8 1, float -5.000000e-01)
  call void @dx.op.storeOutput.f32(i32 5, i32 0, i32 0, i8 2, float 5.000000e-01)
  call void @dx.op.storeOutput.f32(i32 5, i32 0, i32 0, i8 3, float 1.000000e+00)
  call void @dx.op.emitStream(i32 97, i8 0)
  ret void
}

declare float @dx.op.loadInput.f32(i32, i32, i32, i8, i32) #0

declare void @dx.op.storeOutput.f32(i32, i32, i32, i8, float) #1

declare void @dx.op.emitThenCutStream(i32, i8) #1

declare void @dx.op.emitStream(i32, i8) #1

attributes #0 = { nounwind readnone }
attributes #1 = { nounwind }

!dx.version = !{!1}
!dx.valver = !{!2}
!dx.shaderModel = !{!3}
!dx.viewIdState = !{!4}
!dx.entryPoints = !{!5}

!1 = !{i32 1, i32 6}
!2 = !{i32 1, i32 8}
!3 = !{!"gs", i32 6, i32 6}
!4 = !{[9 x i32] [i32 4, i32 4, i32 1, i32 0, i32 0, i32 0, i32 0, i32 0, i32 0]}
!5 = !{void ()* @Finish, !"Finish", !6, null, !14}
!6 = !{!7, !11, null}
!7 = !{!8}
!8 = !{i32 0, !"SV_Position", i8 9, i8 3, !9, i8 4, i32 1, i8 4, i32 0, i8 0, !10}
!9 = !{i32 0}
!10 = !{i32 3, i32 1}
!11 = !{!12}
!12 = !{i32 0, !"SV_Position", i8 9, i8 3, !9, i8 4, i32 1, i8 4, i32 0, i8 0, !13}
!13 = !{i32 3, i32 15}
!14 = !{i32 1, !15}
!15 = !{i32 1, i32 4, i32 1, i32 5, i32 1}
