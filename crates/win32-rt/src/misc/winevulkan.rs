//! Wine 12's public winevulkan.dll functions use the same native bridge as vulkan-1.dll.
//! Share the exact Win64 entry points, including allocator handling, float argument
//! adapters and pipeline hooks. Only names from the public winevulkan.spec map belong
//! here. The loader-specific NvLL functions, promotion aliases and private ICD/COM
//! entry points are outside this module's public surface.
//!
//! Command declarations checked against Wine 12 include/wine/vulkan.h and
//! dlls/{winevulkan/winevulkan,vulkan-1/vulkan-1}.spec, generated from the Khronos
//! Vulkan registry (Copyright 2015-2026 The Khronos Group Inc., Apache-2.0 OR MIT).

pub(crate) use super::vulkan_1::{
    vkAcquireNextImage2KHR, vkAcquireNextImageKHR, vkAllocateCommandBuffers,
    vkAllocateDescriptorSets, vkAllocateMemory, vkBeginCommandBuffer, vkBindBufferMemory,
    vkBindBufferMemory2, vkBindImageMemory, vkBindImageMemory2, vkCmdBeginQuery,
    vkCmdBeginRenderPass, vkCmdBeginRenderPass2, vkCmdBeginRendering, vkCmdBindDescriptorSets,
    vkCmdBindDescriptorSets2, vkCmdBindIndexBuffer, vkCmdBindIndexBuffer2, vkCmdBindPipeline,
    vkCmdBindVertexBuffers, vkCmdBindVertexBuffers2, vkCmdBlitImage, vkCmdBlitImage2,
    vkCmdClearAttachments, vkCmdClearColorImage, vkCmdClearDepthStencilImage, vkCmdCopyBuffer,
    vkCmdCopyBuffer2, vkCmdCopyBufferToImage, vkCmdCopyBufferToImage2, vkCmdCopyImage,
    vkCmdCopyImage2, vkCmdCopyImageToBuffer, vkCmdCopyImageToBuffer2, vkCmdCopyQueryPoolResults,
    vkCmdDispatch, vkCmdDispatchBase, vkCmdDispatchIndirect, vkCmdDraw, vkCmdDrawIndexed,
    vkCmdDrawIndexedIndirect, vkCmdDrawIndexedIndirectCount, vkCmdDrawIndirect,
    vkCmdDrawIndirectCount, vkCmdEndQuery, vkCmdEndRenderPass, vkCmdEndRenderPass2,
    vkCmdEndRendering, vkCmdExecuteCommands, vkCmdFillBuffer, vkCmdNextSubpass, vkCmdNextSubpass2,
    vkCmdPipelineBarrier, vkCmdPipelineBarrier2, vkCmdPushConstants, vkCmdPushConstants2,
    vkCmdPushDescriptorSet, vkCmdPushDescriptorSet2, vkCmdPushDescriptorSetWithTemplate,
    vkCmdPushDescriptorSetWithTemplate2, vkCmdResetEvent, vkCmdResetEvent2, vkCmdResetQueryPool,
    vkCmdResolveImage, vkCmdResolveImage2, vkCmdSetBlendConstants, vkCmdSetCullMode,
    vkCmdSetDepthBias, vkCmdSetDepthBiasEnable, vkCmdSetDepthBounds, vkCmdSetDepthBoundsTestEnable,
    vkCmdSetDepthCompareOp, vkCmdSetDepthTestEnable, vkCmdSetDepthWriteEnable, vkCmdSetDeviceMask,
    vkCmdSetEvent, vkCmdSetEvent2, vkCmdSetFrontFace, vkCmdSetLineStipple, vkCmdSetLineWidth,
    vkCmdSetPrimitiveRestartEnable, vkCmdSetPrimitiveTopology, vkCmdSetRasterizerDiscardEnable,
    vkCmdSetRenderingAttachmentLocations, vkCmdSetRenderingInputAttachmentIndices, vkCmdSetScissor,
    vkCmdSetScissorWithCount, vkCmdSetStencilCompareMask, vkCmdSetStencilOp,
    vkCmdSetStencilReference, vkCmdSetStencilTestEnable, vkCmdSetStencilWriteMask,
    vkCmdSetViewport, vkCmdSetViewportWithCount, vkCmdUpdateBuffer, vkCmdWaitEvents,
    vkCmdWaitEvents2, vkCmdWriteTimestamp, vkCmdWriteTimestamp2, vkCopyImageToImage,
    vkCopyImageToMemory, vkCopyMemoryToImage, vkCreateBuffer, vkCreateBufferView,
    vkCreateCommandPool, vkCreateComputePipelines, vkCreateDescriptorPool,
    vkCreateDescriptorSetLayout, vkCreateDescriptorUpdateTemplate, vkCreateDevice,
    vkCreateDisplayModeKHR, vkCreateDisplayPlaneSurfaceKHR, vkCreateEvent, vkCreateFence,
    vkCreateFramebuffer, vkCreateGraphicsPipelines, vkCreateImage, vkCreateImageView,
    vkCreateInstance, vkCreatePipelineCache, vkCreatePipelineLayout, vkCreatePrivateDataSlot,
    vkCreateQueryPool, vkCreateRenderPass, vkCreateRenderPass2, vkCreateSampler,
    vkCreateSamplerYcbcrConversion, vkCreateSemaphore, vkCreateShaderModule,
    vkCreateSharedSwapchainsKHR, vkCreateSwapchainKHR, vkCreateWin32SurfaceKHR, vkDestroyBuffer,
    vkDestroyBufferView, vkDestroyCommandPool, vkDestroyDescriptorPool,
    vkDestroyDescriptorSetLayout, vkDestroyDescriptorUpdateTemplate, vkDestroyDevice,
    vkDestroyEvent, vkDestroyFence, vkDestroyFramebuffer, vkDestroyImage, vkDestroyImageView,
    vkDestroyInstance, vkDestroyPipeline, vkDestroyPipelineCache, vkDestroyPipelineLayout,
    vkDestroyPrivateDataSlot, vkDestroyQueryPool, vkDestroyRenderPass, vkDestroySampler,
    vkDestroySamplerYcbcrConversion, vkDestroySemaphore, vkDestroyShaderModule,
    vkDestroySurfaceKHR, vkDestroySwapchainKHR, vkDeviceWaitIdle, vkEndCommandBuffer,
    vkEnumerateDeviceExtensionProperties, vkEnumerateDeviceLayerProperties,
    vkEnumerateInstanceExtensionProperties, vkEnumerateInstanceLayerProperties,
    vkEnumerateInstanceVersion, vkEnumeratePhysicalDeviceGroups, vkEnumeratePhysicalDevices,
    vkFlushMappedMemoryRanges, vkFreeCommandBuffers, vkFreeDescriptorSets, vkFreeMemory,
    vkGetBufferDeviceAddress, vkGetBufferMemoryRequirements, vkGetBufferMemoryRequirements2,
    vkGetBufferOpaqueCaptureAddress, vkGetCommandPoolMemoryConsumption,
    vkGetDescriptorSetLayoutSupport, vkGetDeviceBufferMemoryRequirements,
    vkGetDeviceGroupPeerMemoryFeatures, vkGetDeviceGroupPresentCapabilitiesKHR,
    vkGetDeviceGroupSurfacePresentModesKHR, vkGetDeviceImageMemoryRequirements,
    vkGetDeviceImageSparseMemoryRequirements, vkGetDeviceImageSubresourceLayout,
    vkGetDeviceMemoryCommitment, vkGetDeviceMemoryOpaqueCaptureAddress, vkGetDeviceProcAddr,
    vkGetDeviceQueue, vkGetDeviceQueue2, vkGetDisplayModePropertiesKHR,
    vkGetDisplayPlaneCapabilitiesKHR, vkGetDisplayPlaneSupportedDisplaysKHR, vkGetEventStatus,
    vkGetFaultData, vkGetFenceStatus, vkGetImageMemoryRequirements, vkGetImageMemoryRequirements2,
    vkGetImageSparseMemoryRequirements, vkGetImageSparseMemoryRequirements2,
    vkGetImageSubresourceLayout, vkGetImageSubresourceLayout2, vkGetInstanceProcAddr,
    vkGetPhysicalDeviceDisplayPlanePropertiesKHR, vkGetPhysicalDeviceDisplayPropertiesKHR,
    vkGetPhysicalDeviceExternalBufferProperties, vkGetPhysicalDeviceExternalFenceProperties,
    vkGetPhysicalDeviceExternalSemaphoreProperties, vkGetPhysicalDeviceFeatures,
    vkGetPhysicalDeviceFeatures2, vkGetPhysicalDeviceFormatProperties,
    vkGetPhysicalDeviceFormatProperties2, vkGetPhysicalDeviceImageFormatProperties,
    vkGetPhysicalDeviceImageFormatProperties2, vkGetPhysicalDeviceMemoryProperties,
    vkGetPhysicalDeviceMemoryProperties2, vkGetPhysicalDevicePresentRectanglesKHR,
    vkGetPhysicalDeviceProperties, vkGetPhysicalDeviceProperties2,
    vkGetPhysicalDeviceQueueFamilyProperties, vkGetPhysicalDeviceQueueFamilyProperties2,
    vkGetPhysicalDeviceSparseImageFormatProperties,
    vkGetPhysicalDeviceSparseImageFormatProperties2, vkGetPhysicalDeviceSurfaceCapabilities2KHR,
    vkGetPhysicalDeviceSurfaceCapabilitiesKHR, vkGetPhysicalDeviceSurfaceFormats2KHR,
    vkGetPhysicalDeviceSurfaceFormatsKHR, vkGetPhysicalDeviceSurfacePresentModesKHR,
    vkGetPhysicalDeviceSurfaceSupportKHR, vkGetPhysicalDeviceToolProperties,
    vkGetPhysicalDeviceWin32PresentationSupportKHR, vkGetPipelineCacheData, vkGetPrivateData,
    vkGetQueryPoolResults, vkGetRenderAreaGranularity, vkGetRenderingAreaGranularity,
    vkGetSemaphoreCounterValue, vkGetSwapchainImagesKHR, vkInvalidateMappedMemoryRanges,
    vkMapMemory, vkMapMemory2, vkMergePipelineCaches, vkQueueBindSparse, vkQueuePresentKHR,
    vkQueueSubmit, vkQueueSubmit2, vkQueueWaitIdle, vkResetCommandBuffer, vkResetCommandPool,
    vkResetDescriptorPool, vkResetEvent, vkResetFences, vkResetQueryPool, vkSetEvent,
    vkSetPrivateData, vkSignalSemaphore, vkTransitionImageLayout, vkTrimCommandPool, vkUnmapMemory,
    vkUnmapMemory2, vkUpdateDescriptorSetWithTemplate, vkUpdateDescriptorSets, vkWaitForFences,
    vkWaitSemaphores,
};

pub static EXTRA_EXPORTS: &[crate::Export] = &[];
pub static ORDINALS: &[(u16, &str)] = &[];

// @exports vkAcquireNextImage2KHR vkAcquireNextImageKHR vkAllocateCommandBuffers
// @exports vkAllocateDescriptorSets vkAllocateMemory vkBeginCommandBuffer vkBindBufferMemory
// @exports vkBindBufferMemory2 vkBindImageMemory vkBindImageMemory2 vkCmdBeginQuery
// @exports vkCmdBeginRenderPass vkCmdBeginRenderPass2 vkCmdBeginRendering vkCmdBindDescriptorSets
// @exports vkCmdBindDescriptorSets2 vkCmdBindIndexBuffer vkCmdBindIndexBuffer2 vkCmdBindPipeline
// @exports vkCmdBindVertexBuffers vkCmdBindVertexBuffers2 vkCmdBlitImage vkCmdBlitImage2
// @exports vkCmdClearAttachments vkCmdClearColorImage vkCmdClearDepthStencilImage vkCmdCopyBuffer
// @exports vkCmdCopyBuffer2 vkCmdCopyBufferToImage vkCmdCopyBufferToImage2 vkCmdCopyImage
// @exports vkCmdCopyImage2 vkCmdCopyImageToBuffer vkCmdCopyImageToBuffer2 vkCmdCopyQueryPoolResults
// @exports vkCmdDispatch vkCmdDispatchBase vkCmdDispatchIndirect vkCmdDraw vkCmdDrawIndexed
// @exports vkCmdDrawIndexedIndirect vkCmdDrawIndexedIndirectCount vkCmdDrawIndirect
// @exports vkCmdDrawIndirectCount vkCmdEndQuery vkCmdEndRenderPass vkCmdEndRenderPass2
// @exports vkCmdEndRendering vkCmdExecuteCommands vkCmdFillBuffer vkCmdNextSubpass vkCmdNextSubpass2
// @exports vkCmdPipelineBarrier vkCmdPipelineBarrier2 vkCmdPushConstants vkCmdPushConstants2
// @exports vkCmdPushDescriptorSet vkCmdPushDescriptorSet2 vkCmdPushDescriptorSetWithTemplate
// @exports vkCmdPushDescriptorSetWithTemplate2 vkCmdResetEvent vkCmdResetEvent2 vkCmdResetQueryPool
// @exports vkCmdResolveImage vkCmdResolveImage2 vkCmdSetBlendConstants vkCmdSetCullMode
// @exports vkCmdSetDepthBias vkCmdSetDepthBiasEnable vkCmdSetDepthBounds
// @exports vkCmdSetDepthBoundsTestEnable vkCmdSetDepthCompareOp vkCmdSetDepthTestEnable
// @exports vkCmdSetDepthWriteEnable vkCmdSetDeviceMask vkCmdSetEvent vkCmdSetEvent2
// @exports vkCmdSetFrontFace vkCmdSetLineStipple vkCmdSetLineWidth vkCmdSetPrimitiveRestartEnable
// @exports vkCmdSetPrimitiveTopology vkCmdSetRasterizerDiscardEnable
// @exports vkCmdSetRenderingAttachmentLocations vkCmdSetRenderingInputAttachmentIndices
// @exports vkCmdSetScissor vkCmdSetScissorWithCount vkCmdSetStencilCompareMask vkCmdSetStencilOp
// @exports vkCmdSetStencilReference vkCmdSetStencilTestEnable vkCmdSetStencilWriteMask
// @exports vkCmdSetViewport vkCmdSetViewportWithCount vkCmdUpdateBuffer vkCmdWaitEvents
// @exports vkCmdWaitEvents2 vkCmdWriteTimestamp vkCmdWriteTimestamp2 vkCopyImageToImage
// @exports vkCopyImageToMemory vkCopyMemoryToImage vkCreateBuffer vkCreateBufferView
// @exports vkCreateCommandPool vkCreateComputePipelines vkCreateDescriptorPool
// @exports vkCreateDescriptorSetLayout vkCreateDescriptorUpdateTemplate vkCreateDevice
// @exports vkCreateDisplayModeKHR vkCreateDisplayPlaneSurfaceKHR vkCreateEvent vkCreateFence
// @exports vkCreateFramebuffer vkCreateGraphicsPipelines vkCreateImage vkCreateImageView
// @exports vkCreateInstance vkCreatePipelineCache vkCreatePipelineLayout vkCreatePrivateDataSlot
// @exports vkCreateQueryPool vkCreateRenderPass vkCreateRenderPass2 vkCreateSampler
// @exports vkCreateSamplerYcbcrConversion vkCreateSemaphore vkCreateShaderModule
// @exports vkCreateSharedSwapchainsKHR vkCreateSwapchainKHR vkCreateWin32SurfaceKHR vkDestroyBuffer
// @exports vkDestroyBufferView vkDestroyCommandPool vkDestroyDescriptorPool
// @exports vkDestroyDescriptorSetLayout vkDestroyDescriptorUpdateTemplate vkDestroyDevice
// @exports vkDestroyEvent vkDestroyFence vkDestroyFramebuffer vkDestroyImage vkDestroyImageView
// @exports vkDestroyInstance vkDestroyPipeline vkDestroyPipelineCache vkDestroyPipelineLayout
// @exports vkDestroyPrivateDataSlot vkDestroyQueryPool vkDestroyRenderPass vkDestroySampler
// @exports vkDestroySamplerYcbcrConversion vkDestroySemaphore vkDestroyShaderModule
// @exports vkDestroySurfaceKHR vkDestroySwapchainKHR vkDeviceWaitIdle vkEndCommandBuffer
// @exports vkEnumerateDeviceExtensionProperties vkEnumerateDeviceLayerProperties
// @exports vkEnumerateInstanceExtensionProperties vkEnumerateInstanceLayerProperties
// @exports vkEnumerateInstanceVersion vkEnumeratePhysicalDeviceGroups vkEnumeratePhysicalDevices
// @exports vkFlushMappedMemoryRanges vkFreeCommandBuffers vkFreeDescriptorSets vkFreeMemory
// @exports vkGetBufferDeviceAddress vkGetBufferMemoryRequirements vkGetBufferMemoryRequirements2
// @exports vkGetBufferOpaqueCaptureAddress vkGetCommandPoolMemoryConsumption
// @exports vkGetDescriptorSetLayoutSupport vkGetDeviceBufferMemoryRequirements
// @exports vkGetDeviceGroupPeerMemoryFeatures vkGetDeviceGroupPresentCapabilitiesKHR
// @exports vkGetDeviceGroupSurfacePresentModesKHR vkGetDeviceImageMemoryRequirements
// @exports vkGetDeviceImageSparseMemoryRequirements vkGetDeviceImageSubresourceLayout
// @exports vkGetDeviceMemoryCommitment vkGetDeviceMemoryOpaqueCaptureAddress vkGetDeviceProcAddr
// @exports vkGetDeviceQueue vkGetDeviceQueue2 vkGetDisplayModePropertiesKHR
// @exports vkGetDisplayPlaneCapabilitiesKHR vkGetDisplayPlaneSupportedDisplaysKHR vkGetEventStatus
// @exports vkGetFaultData vkGetFenceStatus vkGetImageMemoryRequirements
// @exports vkGetImageMemoryRequirements2 vkGetImageSparseMemoryRequirements
// @exports vkGetImageSparseMemoryRequirements2 vkGetImageSubresourceLayout
// @exports vkGetImageSubresourceLayout2 vkGetInstanceProcAddr
// @exports vkGetPhysicalDeviceDisplayPlanePropertiesKHR vkGetPhysicalDeviceDisplayPropertiesKHR
// @exports vkGetPhysicalDeviceExternalBufferProperties vkGetPhysicalDeviceExternalFenceProperties
// @exports vkGetPhysicalDeviceExternalSemaphoreProperties vkGetPhysicalDeviceFeatures
// @exports vkGetPhysicalDeviceFeatures2 vkGetPhysicalDeviceFormatProperties
// @exports vkGetPhysicalDeviceFormatProperties2 vkGetPhysicalDeviceImageFormatProperties
// @exports vkGetPhysicalDeviceImageFormatProperties2 vkGetPhysicalDeviceMemoryProperties
// @exports vkGetPhysicalDeviceMemoryProperties2 vkGetPhysicalDevicePresentRectanglesKHR
// @exports vkGetPhysicalDeviceProperties vkGetPhysicalDeviceProperties2
// @exports vkGetPhysicalDeviceQueueFamilyProperties vkGetPhysicalDeviceQueueFamilyProperties2
// @exports vkGetPhysicalDeviceSparseImageFormatProperties
// @exports vkGetPhysicalDeviceSparseImageFormatProperties2
// @exports vkGetPhysicalDeviceSurfaceCapabilities2KHR vkGetPhysicalDeviceSurfaceCapabilitiesKHR
// @exports vkGetPhysicalDeviceSurfaceFormats2KHR vkGetPhysicalDeviceSurfaceFormatsKHR
// @exports vkGetPhysicalDeviceSurfacePresentModesKHR vkGetPhysicalDeviceSurfaceSupportKHR
// @exports vkGetPhysicalDeviceToolProperties vkGetPhysicalDeviceWin32PresentationSupportKHR
// @exports vkGetPipelineCacheData vkGetPrivateData vkGetQueryPoolResults vkGetRenderAreaGranularity
// @exports vkGetRenderingAreaGranularity vkGetSemaphoreCounterValue vkGetSwapchainImagesKHR
// @exports vkInvalidateMappedMemoryRanges vkMapMemory vkMapMemory2 vkMergePipelineCaches
// @exports vkQueueBindSparse vkQueuePresentKHR vkQueueSubmit vkQueueSubmit2 vkQueueWaitIdle
// @exports vkResetCommandBuffer vkResetCommandPool vkResetDescriptorPool vkResetEvent vkResetFences
// @exports vkResetQueryPool vkSetEvent vkSetPrivateData vkSignalSemaphore vkTransitionImageLayout
// @exports vkTrimCommandPool vkUnmapMemory vkUnmapMemory2 vkUpdateDescriptorSetWithTemplate
// @exports vkUpdateDescriptorSets vkWaitForFences vkWaitSemaphores

#[cfg(test)]
mod tests {
    #[test]
    fn public_names_use_the_same_win64_entry_points() {
        let provider = crate::find_builtin("winevulkan.dll").unwrap();
        assert!(provider.ordinals.is_empty());
        assert_eq!(provider.exports.len(), 262);
        for export in provider.exports {
            assert_eq!(
                crate::lookup("vulkan-1.dll", export.name),
                Some(export.ptr.0),
                "{}",
                export.name
            );
        }
        for name in [
            "NvLL_VK_Initialize",
            "vkCmdBeginRenderingKHR",
            "vk_icdGetInstanceProcAddr",
            "DllRegisterServer",
        ] {
            assert!(crate::lookup("winevulkan.dll", name).is_none(), "{name}");
        }
    }
}
