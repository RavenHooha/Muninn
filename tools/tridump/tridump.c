/* tridump - render one triangle headless through NVK and dump what Muninn
 * needs: the compiled SM86 shaders and (via NVK_DEBUG=push_dump on stderr)
 * the exact method stream a working driver sends for it.
 *
 * No window system, no swapchain. Renders a 256x256 R8G8B8A8 image with a
 * pitch-linear layout when the driver allows a linear colour attachment -
 * that makes the dumped render-target methods match what Muninn emits -
 * reads the pixels back, verifies them, and writes out.ppm as proof.
 *
 * Run it with:
 *   NVK_DEBUG=push_dump NAK_DEBUG=print NV50_PROG_DEBUG=true ./tridump
 *
 * Outputs (in the working directory):
 *   out.ppm           - the rendered triangle, for eyes
 *   tri.vert.nvkbin   - vkGetShaderBinaryDataEXT blob, if the driver has it
 *   tri.frag.nvkbin   - same for the fragment shader
 * Exit code 0 only if the triangle rendered and the pixels verified.
 */

#include <vulkan/vulkan.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>

#define W 256
#define H 256

static void die(const char *what, VkResult r) {
    fprintf(stderr, "FATAL: %s (VkResult %d)\n", what, (int)r);
    exit(2);
}
#define CHECK(call) do { VkResult r_ = (call); \
    if (r_ != VK_SUCCESS) die(#call, r_); } while (0)

static void *read_file(const char *path, size_t *len) {
    FILE *f = fopen(path, "rb");
    if (!f) { fprintf(stderr, "FATAL: cannot open %s\n", path); exit(2); }
    fseek(f, 0, SEEK_END);
    long n = ftell(f);
    fseek(f, 0, SEEK_SET);
    void *buf = malloc(n);
    if (fread(buf, 1, n, f) != (size_t)n) {
        fprintf(stderr, "FATAL: short read on %s\n", path);
        exit(2);
    }
    fclose(f);
    *len = (size_t)n;
    return buf;
}

static uint32_t memory_type(VkPhysicalDevice pdev, uint32_t bits,
                            VkMemoryPropertyFlags want) {
    VkPhysicalDeviceMemoryProperties mp;
    vkGetPhysicalDeviceMemoryProperties(pdev, &mp);
    for (uint32_t i = 0; i < mp.memoryTypeCount; i++) {
        if ((bits & (1u << i)) &&
            (mp.memoryTypes[i].propertyFlags & want) == want)
            return i;
    }
    fprintf(stderr, "FATAL: no memory type for bits %#x want %#x\n",
            bits, want);
    exit(2);
}

int main(void) {
    /* ---- instance ---------------------------------------------------- */
    VkApplicationInfo app = {
        .sType = VK_STRUCTURE_TYPE_APPLICATION_INFO,
        .pApplicationName = "tridump",
        .apiVersion = VK_API_VERSION_1_3,
    };
    VkInstanceCreateInfo ici = {
        .sType = VK_STRUCTURE_TYPE_INSTANCE_CREATE_INFO,
        .pApplicationInfo = &app,
    };
    VkInstance inst;
    CHECK(vkCreateInstance(&ici, NULL, &inst));

    /* ---- pick the NVIDIA device through NVK -------------------------- */
    uint32_t n = 0;
    CHECK(vkEnumeratePhysicalDevices(inst, &n, NULL));
    if (n == 0) { fprintf(stderr, "FATAL: no Vulkan devices\n"); return 2; }
    VkPhysicalDevice devs[16];
    if (n > 16) n = 16;
    CHECK(vkEnumeratePhysicalDevices(inst, &n, devs));

    VkPhysicalDevice pdev = VK_NULL_HANDLE;
    for (uint32_t i = 0; i < n; i++) {
        VkPhysicalDeviceDriverProperties drv = {
            .sType = VK_STRUCTURE_TYPE_PHYSICAL_DEVICE_DRIVER_PROPERTIES,
        };
        VkPhysicalDeviceProperties2 p2 = {
            .sType = VK_STRUCTURE_TYPE_PHYSICAL_DEVICE_PROPERTIES_2,
            .pNext = &drv,
        };
        vkGetPhysicalDeviceProperties2(devs[i], &p2);
        printf("device %u: %s  vendor %#x device %#x  driver \"%s\" %s\n",
               i, p2.properties.deviceName, p2.properties.vendorID,
               p2.properties.deviceID, drv.driverName, drv.driverInfo);
        if (p2.properties.vendorID == 0x10de && pdev == VK_NULL_HANDLE)
            pdev = devs[i];
    }
    if (pdev == VK_NULL_HANDLE) {
        fprintf(stderr, "FATAL: no NVIDIA device - is nouveau loaded and "
                "the GPU visible? (lspci -k, dmesg | grep -i gsp)\n");
        return 2;
    }

    /* ---- queue family ------------------------------------------------ */
    uint32_t qn = 0, qfam = ~0u;
    vkGetPhysicalDeviceQueueFamilyProperties(pdev, &qn, NULL);
    VkQueueFamilyProperties qf[16];
    if (qn > 16) qn = 16;
    vkGetPhysicalDeviceQueueFamilyProperties(pdev, &qn, qf);
    for (uint32_t i = 0; i < qn; i++) {
        if (qf[i].queueFlags & VK_QUEUE_GRAPHICS_BIT) { qfam = i; break; }
    }
    if (qfam == ~0u) { fprintf(stderr, "FATAL: no graphics queue\n"); return 2; }

    /* ---- shader-object extension present? ---------------------------- */
    int have_shader_object = 0;
    {
        uint32_t en = 0;
        vkEnumerateDeviceExtensionProperties(pdev, NULL, &en, NULL);
        VkExtensionProperties *eps = malloc(en * sizeof(*eps));
        vkEnumerateDeviceExtensionProperties(pdev, NULL, &en, eps);
        for (uint32_t i = 0; i < en; i++) {
            if (strcmp(eps[i].extensionName, "VK_EXT_shader_object") == 0)
                have_shader_object = 1;
        }
        free(eps);
    }
    printf("VK_EXT_shader_object: %s\n",
           have_shader_object ? "present" : "absent");

    /* ---- device ------------------------------------------------------ */
    float prio = 1.0f;
    VkDeviceQueueCreateInfo qci = {
        .sType = VK_STRUCTURE_TYPE_DEVICE_QUEUE_CREATE_INFO,
        .queueFamilyIndex = qfam,
        .queueCount = 1,
        .pQueuePriorities = &prio,
    };
    VkPhysicalDeviceShaderObjectFeaturesEXT sof = {
        .sType = VK_STRUCTURE_TYPE_PHYSICAL_DEVICE_SHADER_OBJECT_FEATURES_EXT,
        .shaderObject = VK_TRUE,
    };
    VkPhysicalDeviceVulkan13Features f13 = {
        .sType = VK_STRUCTURE_TYPE_PHYSICAL_DEVICE_VULKAN_1_3_FEATURES,
        .pNext = have_shader_object ? &sof : NULL,
        .dynamicRendering = VK_TRUE,
    };
    const char *dev_exts[1] = { "VK_EXT_shader_object" };
    VkDeviceCreateInfo dci = {
        .sType = VK_STRUCTURE_TYPE_DEVICE_CREATE_INFO,
        .pNext = &f13,
        .queueCreateInfoCount = 1,
        .pQueueCreateInfos = &qci,
        .enabledExtensionCount = have_shader_object ? 1u : 0u,
        .ppEnabledExtensionNames = dev_exts,
    };
    VkDevice dev;
    CHECK(vkCreateDevice(pdev, &dci, NULL, &dev));
    VkQueue queue;
    vkGetDeviceQueue(dev, qfam, 0, &queue);

    /* ---- shader modules ---------------------------------------------- */
    size_t vs_len, fs_len;
    void *vs_spv = read_file("tri.vert.spv", &vs_len);
    void *fs_spv = read_file("tri.frag.spv", &fs_len);
    VkShaderModuleCreateInfo smci = {
        .sType = VK_STRUCTURE_TYPE_SHADER_MODULE_CREATE_INFO,
        .codeSize = vs_len,
        .pCode = vs_spv,
    };
    VkShaderModule vs_mod, fs_mod;
    CHECK(vkCreateShaderModule(dev, &smci, NULL, &vs_mod));
    smci.codeSize = fs_len;
    smci.pCode = fs_spv;
    CHECK(vkCreateShaderModule(dev, &smci, NULL, &fs_mod));

    /* ---- the render target: linear if the driver allows it ----------- */
    VkFormat fmt = VK_FORMAT_R8G8B8A8_UNORM;
    VkFormatProperties fp;
    vkGetPhysicalDeviceFormatProperties(pdev, fmt, &fp);
    VkFormatFeatureFlags need = VK_FORMAT_FEATURE_COLOR_ATTACHMENT_BIT |
                                VK_FORMAT_FEATURE_TRANSFER_SRC_BIT;
    VkImageTiling tiling =
        ((fp.linearTilingFeatures & need) == need)
        ? VK_IMAGE_TILING_LINEAR : VK_IMAGE_TILING_OPTIMAL;
    printf("render target tiling: %s\n",
           tiling == VK_IMAGE_TILING_LINEAR ? "LINEAR (pitch - matches "
           "Muninn's target)" : "OPTIMAL (blocklinear - linear attachment "
           "not offered)");

    VkImageCreateInfo imgci = {
        .sType = VK_STRUCTURE_TYPE_IMAGE_CREATE_INFO,
        .imageType = VK_IMAGE_TYPE_2D,
        .format = fmt,
        .extent = { W, H, 1 },
        .mipLevels = 1,
        .arrayLayers = 1,
        .samples = VK_SAMPLE_COUNT_1_BIT,
        .tiling = tiling,
        .usage = VK_IMAGE_USAGE_COLOR_ATTACHMENT_BIT |
                 VK_IMAGE_USAGE_TRANSFER_SRC_BIT,
        .initialLayout = VK_IMAGE_LAYOUT_UNDEFINED,
    };
    VkImage img;
    CHECK(vkCreateImage(dev, &imgci, NULL, &img));
    VkMemoryRequirements mr;
    vkGetImageMemoryRequirements(dev, img, &mr);
    VkMemoryAllocateInfo mai = {
        .sType = VK_STRUCTURE_TYPE_MEMORY_ALLOCATE_INFO,
        .allocationSize = mr.size,
        .memoryTypeIndex = memory_type(pdev, mr.memoryTypeBits,
                                       VK_MEMORY_PROPERTY_DEVICE_LOCAL_BIT),
    };
    VkDeviceMemory img_mem;
    CHECK(vkAllocateMemory(dev, &mai, NULL, &img_mem));
    CHECK(vkBindImageMemory(dev, img, img_mem, 0));

    VkImageViewCreateInfo ivci = {
        .sType = VK_STRUCTURE_TYPE_IMAGE_VIEW_CREATE_INFO,
        .image = img,
        .viewType = VK_IMAGE_VIEW_TYPE_2D,
        .format = fmt,
        .subresourceRange = { VK_IMAGE_ASPECT_COLOR_BIT, 0, 1, 0, 1 },
    };
    VkImageView view;
    CHECK(vkCreateImageView(dev, &ivci, NULL, &view));

    /* ---- vertex buffer: three positions ------------------------------ */
    /* Vulkan clip space has +y down, so -0.8 is the top of the screen. */
    float verts[9] = {
        -0.8f,  0.8f, 0.0f,
         0.8f,  0.8f, 0.0f,
         0.0f, -0.8f, 0.0f,
    };
    VkBufferCreateInfo vbci = {
        .sType = VK_STRUCTURE_TYPE_BUFFER_CREATE_INFO,
        .size = sizeof(verts),
        .usage = VK_BUFFER_USAGE_VERTEX_BUFFER_BIT,
    };
    VkBuffer vb;
    CHECK(vkCreateBuffer(dev, &vbci, NULL, &vb));
    vkGetBufferMemoryRequirements(dev, vb, &mr);
    mai.allocationSize = mr.size;
    mai.memoryTypeIndex = memory_type(
        pdev, mr.memoryTypeBits,
        VK_MEMORY_PROPERTY_HOST_VISIBLE_BIT |
        VK_MEMORY_PROPERTY_HOST_COHERENT_BIT);
    VkDeviceMemory vb_mem;
    CHECK(vkAllocateMemory(dev, &mai, NULL, &vb_mem));
    CHECK(vkBindBufferMemory(dev, vb, vb_mem, 0));
    void *map;
    CHECK(vkMapMemory(dev, vb_mem, 0, sizeof(verts), 0, &map));
    memcpy(map, verts, sizeof(verts));
    vkUnmapMemory(dev, vb_mem);

    /* ---- readback buffer ---------------------------------------------- */
    VkBufferCreateInfo rbci = {
        .sType = VK_STRUCTURE_TYPE_BUFFER_CREATE_INFO,
        .size = W * H * 4,
        .usage = VK_BUFFER_USAGE_TRANSFER_DST_BIT,
    };
    VkBuffer rb;
    CHECK(vkCreateBuffer(dev, &rbci, NULL, &rb));
    vkGetBufferMemoryRequirements(dev, rb, &mr);
    mai.allocationSize = mr.size;
    mai.memoryTypeIndex = memory_type(
        pdev, mr.memoryTypeBits,
        VK_MEMORY_PROPERTY_HOST_VISIBLE_BIT |
        VK_MEMORY_PROPERTY_HOST_COHERENT_BIT);
    VkDeviceMemory rb_mem;
    CHECK(vkAllocateMemory(dev, &mai, NULL, &rb_mem));
    CHECK(vkBindBufferMemory(dev, rb, rb_mem, 0));

    /* ---- pipeline ------------------------------------------------------ */
    VkPipelineLayoutCreateInfo plci = {
        .sType = VK_STRUCTURE_TYPE_PIPELINE_LAYOUT_CREATE_INFO,
    };
    VkPipelineLayout layout;
    CHECK(vkCreatePipelineLayout(dev, &plci, NULL, &layout));

    VkPipelineShaderStageCreateInfo stages[2] = {
        { .sType = VK_STRUCTURE_TYPE_PIPELINE_SHADER_STAGE_CREATE_INFO,
          .stage = VK_SHADER_STAGE_VERTEX_BIT,
          .module = vs_mod, .pName = "main" },
        { .sType = VK_STRUCTURE_TYPE_PIPELINE_SHADER_STAGE_CREATE_INFO,
          .stage = VK_SHADER_STAGE_FRAGMENT_BIT,
          .module = fs_mod, .pName = "main" },
    };
    VkVertexInputBindingDescription vbind = {
        .binding = 0, .stride = 12,
        .inputRate = VK_VERTEX_INPUT_RATE_VERTEX,
    };
    VkVertexInputAttributeDescription vattr = {
        .location = 0, .binding = 0,
        .format = VK_FORMAT_R32G32B32_SFLOAT, .offset = 0,
    };
    VkPipelineVertexInputStateCreateInfo vin = {
        .sType = VK_STRUCTURE_TYPE_PIPELINE_VERTEX_INPUT_STATE_CREATE_INFO,
        .vertexBindingDescriptionCount = 1,
        .pVertexBindingDescriptions = &vbind,
        .vertexAttributeDescriptionCount = 1,
        .pVertexAttributeDescriptions = &vattr,
    };
    VkPipelineInputAssemblyStateCreateInfo ia = {
        .sType =
            VK_STRUCTURE_TYPE_PIPELINE_INPUT_ASSEMBLY_STATE_CREATE_INFO,
        .topology = VK_PRIMITIVE_TOPOLOGY_TRIANGLE_LIST,
    };
    VkViewport vp = { 0, 0, W, H, 0.0f, 1.0f };
    VkRect2D sc = { { 0, 0 }, { W, H } };
    VkPipelineViewportStateCreateInfo vps = {
        .sType = VK_STRUCTURE_TYPE_PIPELINE_VIEWPORT_STATE_CREATE_INFO,
        .viewportCount = 1, .pViewports = &vp,
        .scissorCount = 1, .pScissors = &sc,
    };
    VkPipelineRasterizationStateCreateInfo rast = {
        .sType =
            VK_STRUCTURE_TYPE_PIPELINE_RASTERIZATION_STATE_CREATE_INFO,
        .polygonMode = VK_POLYGON_MODE_FILL,
        .cullMode = VK_CULL_MODE_NONE,
        .frontFace = VK_FRONT_FACE_COUNTER_CLOCKWISE,
        .lineWidth = 1.0f,
    };
    VkPipelineMultisampleStateCreateInfo ms = {
        .sType = VK_STRUCTURE_TYPE_PIPELINE_MULTISAMPLE_STATE_CREATE_INFO,
        .rasterizationSamples = VK_SAMPLE_COUNT_1_BIT,
    };
    VkPipelineColorBlendAttachmentState blend_att = {
        .colorWriteMask = VK_COLOR_COMPONENT_R_BIT |
                          VK_COLOR_COMPONENT_G_BIT |
                          VK_COLOR_COMPONENT_B_BIT |
                          VK_COLOR_COMPONENT_A_BIT,
    };
    VkPipelineColorBlendStateCreateInfo blend = {
        .sType = VK_STRUCTURE_TYPE_PIPELINE_COLOR_BLEND_STATE_CREATE_INFO,
        .attachmentCount = 1,
        .pAttachments = &blend_att,
    };
    VkPipelineRenderingCreateInfo rend = {
        .sType = VK_STRUCTURE_TYPE_PIPELINE_RENDERING_CREATE_INFO,
        .colorAttachmentCount = 1,
        .pColorAttachmentFormats = &fmt,
    };
    VkGraphicsPipelineCreateInfo gpci = {
        .sType = VK_STRUCTURE_TYPE_GRAPHICS_PIPELINE_CREATE_INFO,
        .pNext = &rend,
        .stageCount = 2,
        .pStages = stages,
        .pVertexInputState = &vin,
        .pInputAssemblyState = &ia,
        .pViewportState = &vps,
        .pRasterizationState = &rast,
        .pMultisampleState = &ms,
        .pColorBlendState = &blend,
        .layout = layout,
    };
    VkPipeline pipe;
    CHECK(vkCreateGraphicsPipelines(dev, VK_NULL_HANDLE, 1, &gpci, NULL,
                                    &pipe));

    /* ---- record and submit -------------------------------------------- */
    VkCommandPoolCreateInfo cpci = {
        .sType = VK_STRUCTURE_TYPE_COMMAND_POOL_CREATE_INFO,
        .queueFamilyIndex = qfam,
    };
    VkCommandPool pool;
    CHECK(vkCreateCommandPool(dev, &cpci, NULL, &pool));
    VkCommandBufferAllocateInfo cbai = {
        .sType = VK_STRUCTURE_TYPE_COMMAND_BUFFER_ALLOCATE_INFO,
        .commandPool = pool,
        .level = VK_COMMAND_BUFFER_LEVEL_PRIMARY,
        .commandBufferCount = 1,
    };
    VkCommandBuffer cmd;
    CHECK(vkAllocateCommandBuffers(dev, &cbai, &cmd));
    VkCommandBufferBeginInfo cbbi = {
        .sType = VK_STRUCTURE_TYPE_COMMAND_BUFFER_BEGIN_INFO,
        .flags = VK_COMMAND_BUFFER_USAGE_ONE_TIME_SUBMIT_BIT,
    };
    CHECK(vkBeginCommandBuffer(cmd, &cbbi));

    VkImageMemoryBarrier to_rt = {
        .sType = VK_STRUCTURE_TYPE_IMAGE_MEMORY_BARRIER,
        .srcAccessMask = 0,
        .dstAccessMask = VK_ACCESS_COLOR_ATTACHMENT_WRITE_BIT,
        .oldLayout = VK_IMAGE_LAYOUT_UNDEFINED,
        .newLayout = VK_IMAGE_LAYOUT_COLOR_ATTACHMENT_OPTIMAL,
        .srcQueueFamilyIndex = VK_QUEUE_FAMILY_IGNORED,
        .dstQueueFamilyIndex = VK_QUEUE_FAMILY_IGNORED,
        .image = img,
        .subresourceRange = { VK_IMAGE_ASPECT_COLOR_BIT, 0, 1, 0, 1 },
    };
    vkCmdPipelineBarrier(cmd, VK_PIPELINE_STAGE_TOP_OF_PIPE_BIT,
                         VK_PIPELINE_STAGE_COLOR_ATTACHMENT_OUTPUT_BIT,
                         0, 0, NULL, 0, NULL, 1, &to_rt);

    VkRenderingAttachmentInfo att = {
        .sType = VK_STRUCTURE_TYPE_RENDERING_ATTACHMENT_INFO,
        .imageView = view,
        .imageLayout = VK_IMAGE_LAYOUT_COLOR_ATTACHMENT_OPTIMAL,
        .loadOp = VK_ATTACHMENT_LOAD_OP_CLEAR,
        .storeOp = VK_ATTACHMENT_STORE_OP_STORE,
        .clearValue = { .color = { .float32 = { 0, 0, 0, 1 } } },
    };
    VkRenderingInfo ri = {
        .sType = VK_STRUCTURE_TYPE_RENDERING_INFO,
        .renderArea = { { 0, 0 }, { W, H } },
        .layerCount = 1,
        .colorAttachmentCount = 1,
        .pColorAttachments = &att,
    };
    vkCmdBeginRendering(cmd, &ri);
    vkCmdBindPipeline(cmd, VK_PIPELINE_BIND_POINT_GRAPHICS, pipe);
    VkDeviceSize zero = 0;
    vkCmdBindVertexBuffers(cmd, 0, 1, &vb, &zero);
    vkCmdDraw(cmd, 3, 1, 0, 0);
    vkCmdEndRendering(cmd);

    VkImageMemoryBarrier to_src = to_rt;
    to_src.srcAccessMask = VK_ACCESS_COLOR_ATTACHMENT_WRITE_BIT;
    to_src.dstAccessMask = VK_ACCESS_TRANSFER_READ_BIT;
    to_src.oldLayout = VK_IMAGE_LAYOUT_COLOR_ATTACHMENT_OPTIMAL;
    to_src.newLayout = VK_IMAGE_LAYOUT_TRANSFER_SRC_OPTIMAL;
    vkCmdPipelineBarrier(cmd, VK_PIPELINE_STAGE_COLOR_ATTACHMENT_OUTPUT_BIT,
                         VK_PIPELINE_STAGE_TRANSFER_BIT,
                         0, 0, NULL, 0, NULL, 1, &to_src);

    VkBufferImageCopy copy = {
        .imageSubresource = { VK_IMAGE_ASPECT_COLOR_BIT, 0, 0, 1 },
        .imageExtent = { W, H, 1 },
    };
    vkCmdCopyImageToBuffer(cmd, img, VK_IMAGE_LAYOUT_TRANSFER_SRC_OPTIMAL,
                           rb, 1, &copy);

    VkBufferMemoryBarrier to_host = {
        .sType = VK_STRUCTURE_TYPE_BUFFER_MEMORY_BARRIER,
        .srcAccessMask = VK_ACCESS_TRANSFER_WRITE_BIT,
        .dstAccessMask = VK_ACCESS_HOST_READ_BIT,
        .srcQueueFamilyIndex = VK_QUEUE_FAMILY_IGNORED,
        .dstQueueFamilyIndex = VK_QUEUE_FAMILY_IGNORED,
        .buffer = rb,
        .size = VK_WHOLE_SIZE,
    };
    vkCmdPipelineBarrier(cmd, VK_PIPELINE_STAGE_TRANSFER_BIT,
                         VK_PIPELINE_STAGE_HOST_BIT,
                         0, 0, NULL, 1, &to_host, 0, NULL);
    CHECK(vkEndCommandBuffer(cmd));

    VkFenceCreateInfo fci = { .sType = VK_STRUCTURE_TYPE_FENCE_CREATE_INFO };
    VkFence fence;
    CHECK(vkCreateFence(dev, &fci, NULL, &fence));
    VkSubmitInfo si = {
        .sType = VK_STRUCTURE_TYPE_SUBMIT_INFO,
        .commandBufferCount = 1,
        .pCommandBuffers = &cmd,
    };
    CHECK(vkQueueSubmit(queue, 1, &si, fence));
    CHECK(vkWaitForFences(dev, 1, &fence, VK_TRUE, 10ull * 1000 * 1000 * 1000));

    /* ---- read back, verify, write the picture ------------------------- */
    unsigned char *px;
    CHECK(vkMapMemory(dev, rb_mem, 0, VK_WHOLE_SIZE, 0, (void **)&px));

    /* centre must be orange (255, ~128, 0); the corner above the
     * triangle's top vertex must still be the black clear. */
    unsigned char *c = px + ((H / 2) * W + W / 2) * 4;
    unsigned char *k = px + (8 * W + 8) * 4;
    int centre_ok = c[0] == 255 && c[1] >= 120 && c[1] <= 136 && c[2] == 0;
    int corner_ok = k[0] == 0 && k[1] == 0 && k[2] == 0;
    printf("centre pixel: %u %u %u %u (want 255 ~128 0 255)\n",
           c[0], c[1], c[2], c[3]);
    printf("corner pixel: %u %u %u %u (want 0 0 0 255)\n",
           k[0], k[1], k[2], k[3]);

    FILE *ppm = fopen("out.ppm", "wb");
    if (ppm) {
        fprintf(ppm, "P6\n%d %d\n255\n", W, H);
        for (int i = 0; i < W * H; i++)
            fwrite(px + i * 4, 1, 3, ppm);
        fclose(ppm);
        printf("wrote out.ppm\n");
    }
    vkUnmapMemory(dev, rb_mem);

    /* ---- shader binaries, if the driver will hand them over ----------- */
    if (have_shader_object) {
        PFN_vkCreateShadersEXT create_shaders =
            (PFN_vkCreateShadersEXT)
            vkGetDeviceProcAddr(dev, "vkCreateShadersEXT");
        PFN_vkGetShaderBinaryDataEXT get_binary =
            (PFN_vkGetShaderBinaryDataEXT)
            vkGetDeviceProcAddr(dev, "vkGetShaderBinaryDataEXT");
        PFN_vkDestroyShaderEXT destroy_shader =
            (PFN_vkDestroyShaderEXT)
            vkGetDeviceProcAddr(dev, "vkDestroyShaderEXT");
        if (create_shaders && get_binary) {
            VkShaderCreateInfoEXT scis[2] = {
                { .sType = VK_STRUCTURE_TYPE_SHADER_CREATE_INFO_EXT,
                  .stage = VK_SHADER_STAGE_VERTEX_BIT,
                  .nextStage = VK_SHADER_STAGE_FRAGMENT_BIT,
                  .codeType = VK_SHADER_CODE_TYPE_SPIRV_EXT,
                  .codeSize = vs_len, .pCode = vs_spv, .pName = "main" },
                { .sType = VK_STRUCTURE_TYPE_SHADER_CREATE_INFO_EXT,
                  .stage = VK_SHADER_STAGE_FRAGMENT_BIT,
                  .codeType = VK_SHADER_CODE_TYPE_SPIRV_EXT,
                  .codeSize = fs_len, .pCode = fs_spv, .pName = "main" },
            };
            VkShaderEXT shaders[2];
            VkResult r = create_shaders(dev, 2, scis, NULL, shaders);
            if (r == VK_SUCCESS) {
                const char *names[2] = { "tri.vert.nvkbin",
                                         "tri.frag.nvkbin" };
                for (int i = 0; i < 2; i++) {
                    size_t sz = 0;
                    if (get_binary(dev, shaders[i], &sz, NULL)
                            == VK_SUCCESS && sz > 0) {
                        void *blob = malloc(sz);
                        if (get_binary(dev, shaders[i], &sz, blob)
                                == VK_SUCCESS) {
                            FILE *f = fopen(names[i], "wb");
                            fwrite(blob, 1, sz, f);
                            fclose(f);
                            printf("wrote %s (%zu bytes)\n", names[i], sz);
                        }
                        free(blob);
                    }
                    if (destroy_shader)
                        destroy_shader(dev, shaders[i], NULL);
                }
            } else {
                printf("vkCreateShadersEXT failed (%d) - no binary blobs, "
                       "the hex dump on stderr is the fallback\n", (int)r);
            }
        }
    } else {
        printf("no VK_EXT_shader_object - shader bytes come from the "
               "NV50_PROG_DEBUG hex dump on stderr (debug Mesa builds)\n");
    }

    if (centre_ok && corner_ok) {
        printf("TRIANGLE OK - the dump on stderr describes a stream that "
               "really drew\n");
        return 0;
    }
    printf("TRIANGLE WRONG - pixels did not verify; the dump still "
           "captured whatever the driver did\n");
    return 1;
}
