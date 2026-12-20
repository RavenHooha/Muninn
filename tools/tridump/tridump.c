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

/* Create one shader object, pull its binary, write it out. */
static void export_one(VkDevice dev,
                       PFN_vkCreateShadersEXT create_shaders,
                       PFN_vkGetShaderBinaryDataEXT get_binary,
                       PFN_vkDestroyShaderEXT destroy_shader,
                       VkShaderStageFlagBits stage, VkShaderStageFlags next,
                       const void *spv, size_t len,
                       const VkDescriptorSetLayout *sets, uint32_t set_count,
                       const char *name) {
    VkShaderCreateInfoEXT sci = {
        .sType = VK_STRUCTURE_TYPE_SHADER_CREATE_INFO_EXT,
        .stage = stage,
        .nextStage = next,
        .codeType = VK_SHADER_CODE_TYPE_SPIRV_EXT,
        .codeSize = len,
        .pCode = spv,
        .pName = "main",
        .setLayoutCount = set_count,
        .pSetLayouts = sets,
    };
    VkShaderEXT sh;
    if (create_shaders(dev, 1, &sci, NULL, &sh) != VK_SUCCESS) {
        printf("no shader object for %s\n", name);
        return;
    }
    size_t sz = 0;
    if (get_binary(dev, sh, &sz, NULL) == VK_SUCCESS && sz > 0) {
        void *blob = malloc(sz);
        if (get_binary(dev, sh, &sz, blob) == VK_SUCCESS) {
            FILE *f = fopen(name, "wb");
            fwrite(blob, 1, sz, f);
            fclose(f);
            printf("wrote %s (%zu bytes)\n", name, sz);
        }
        free(blob);
    }
    if (destroy_shader)
        destroy_shader(dev, sh, NULL);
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

    /* centre must be pure red; the corner above the triangle's top
     * vertex must still be the black clear. */
    unsigned char *c = px + ((H / 2) * W + W / 2) * 4;
    unsigned char *k = px + (8 * W + 8) * 4;
    int centre_ok = c[0] == 255 && c[1] == 0 && c[2] == 0;
    int corner_ok = k[0] == 0 && k[1] == 0 && k[2] == 0;
    printf("centre pixel: %u %u %u %u (want 255 0 0 255)\n",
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

    /* =================================================================
     * Phase 2: the textured quad - the compositor's primitive. A 2x2
     * checkerboard sampled across a quad, verified at the quarter
     * points, and the push dump on stderr now carries the texture
     * header pool setup for this exact GPU.
     * ================================================================= */
    int quad_ok = 0;
    {
        size_t qvs_len, qfs_len;
        void *qvs = read_file("quad.vert.spv", &qvs_len);
        void *qfs = read_file("quad.frag.spv", &qfs_len);
        VkShaderModuleCreateInfo mci = {
            .sType = VK_STRUCTURE_TYPE_SHADER_MODULE_CREATE_INFO,
            .codeSize = qvs_len, .pCode = qvs,
        };
        VkShaderModule qvs_mod, qfs_mod;
        CHECK(vkCreateShaderModule(dev, &mci, NULL, &qvs_mod));
        mci.codeSize = qfs_len; mci.pCode = qfs;
        CHECK(vkCreateShaderModule(dev, &mci, NULL, &qfs_mod));

        VkSamplerCreateInfo smp = {
            .sType = VK_STRUCTURE_TYPE_SAMPLER_CREATE_INFO,
            .magFilter = VK_FILTER_NEAREST,
            .minFilter = VK_FILTER_NEAREST,
            .addressModeU = VK_SAMPLER_ADDRESS_MODE_CLAMP_TO_EDGE,
            .addressModeV = VK_SAMPLER_ADDRESS_MODE_CLAMP_TO_EDGE,
            .addressModeW = VK_SAMPLER_ADDRESS_MODE_CLAMP_TO_EDGE,
        };
        VkSampler sampler;
        CHECK(vkCreateSampler(dev, &smp, NULL, &sampler));

        VkDescriptorSetLayoutBinding bind = {
            .binding = 0,
            .descriptorType = VK_DESCRIPTOR_TYPE_COMBINED_IMAGE_SAMPLER,
            .descriptorCount = 1,
            .stageFlags = VK_SHADER_STAGE_FRAGMENT_BIT,
        };
        VkDescriptorSetLayoutCreateInfo dslci = {
            .sType = VK_STRUCTURE_TYPE_DESCRIPTOR_SET_LAYOUT_CREATE_INFO,
            .bindingCount = 1, .pBindings = &bind,
        };
        VkDescriptorSetLayout dsl;
        CHECK(vkCreateDescriptorSetLayout(dev, &dslci, NULL, &dsl));
        VkPipelineLayoutCreateInfo plci2 = {
            .sType = VK_STRUCTURE_TYPE_PIPELINE_LAYOUT_CREATE_INFO,
            .setLayoutCount = 1, .pSetLayouts = &dsl,
        };
        VkPipelineLayout layout2;
        CHECK(vkCreatePipelineLayout(dev, &plci2, NULL, &layout2));
        VkDescriptorPoolSize psz = {
            .type = VK_DESCRIPTOR_TYPE_COMBINED_IMAGE_SAMPLER,
            .descriptorCount = 1,
        };
        VkDescriptorPoolCreateInfo dpci = {
            .sType = VK_STRUCTURE_TYPE_DESCRIPTOR_POOL_CREATE_INFO,
            .maxSets = 1, .poolSizeCount = 1, .pPoolSizes = &psz,
        };
        VkDescriptorPool dpool;
        CHECK(vkCreateDescriptorPool(dev, &dpci, NULL, &dpool));
        VkDescriptorSetAllocateInfo dsai = {
            .sType = VK_STRUCTURE_TYPE_DESCRIPTOR_SET_ALLOCATE_INFO,
            .descriptorPool = dpool,
            .descriptorSetCount = 1, .pSetLayouts = &dsl,
        };
        VkDescriptorSet dset;
        CHECK(vkAllocateDescriptorSets(dev, &dsai, &dset));

        /* The texture: 64x64, a 2x2 checker of white and blue. */
        enum { TW = 64, TH = 64, BLOCK = 32 };
        VkBufferCreateInfo stci = {
            .sType = VK_STRUCTURE_TYPE_BUFFER_CREATE_INFO,
            .size = TW * TH * 4,
            .usage = VK_BUFFER_USAGE_TRANSFER_SRC_BIT,
        };
        VkBuffer staging;
        CHECK(vkCreateBuffer(dev, &stci, NULL, &staging));
        VkMemoryRequirements smr;
        vkGetBufferMemoryRequirements(dev, staging, &smr);
        VkMemoryAllocateInfo smai = {
            .sType = VK_STRUCTURE_TYPE_MEMORY_ALLOCATE_INFO,
            .allocationSize = smr.size,
            .memoryTypeIndex = memory_type(pdev, smr.memoryTypeBits,
                VK_MEMORY_PROPERTY_HOST_VISIBLE_BIT |
                VK_MEMORY_PROPERTY_HOST_COHERENT_BIT),
        };
        VkDeviceMemory staging_mem;
        CHECK(vkAllocateMemory(dev, &smai, NULL, &staging_mem));
        CHECK(vkBindBufferMemory(dev, staging, staging_mem, 0));
        unsigned char *tex;
        CHECK(vkMapMemory(dev, staging_mem, 0, VK_WHOLE_SIZE, 0,
                          (void **)&tex));
        for (int y = 0; y < TH; y++) {
            for (int x = 0; x < TW; x++) {
                int white = ((x / BLOCK) + (y / BLOCK)) % 2 == 0;
                unsigned char *p = tex + (y * TW + x) * 4;
                p[0] = white ? 255 : 0;
                p[1] = white ? 255 : 0;
                p[2] = 255; /* blue everywhere, white where white */
                p[3] = 255;
            }
        }
        vkUnmapMemory(dev, staging_mem);

        VkImageCreateInfo tci = {
            .sType = VK_STRUCTURE_TYPE_IMAGE_CREATE_INFO,
            .imageType = VK_IMAGE_TYPE_2D,
            .format = VK_FORMAT_R8G8B8A8_UNORM,
            .extent = { TW, TH, 1 },
            .mipLevels = 1, .arrayLayers = 1,
            .samples = VK_SAMPLE_COUNT_1_BIT,
            .tiling = VK_IMAGE_TILING_OPTIMAL,
            .usage = VK_IMAGE_USAGE_SAMPLED_BIT |
                     VK_IMAGE_USAGE_TRANSFER_DST_BIT,
            .initialLayout = VK_IMAGE_LAYOUT_UNDEFINED,
        };
        VkImage timg;
        CHECK(vkCreateImage(dev, &tci, NULL, &timg));
        VkMemoryRequirements tmr;
        vkGetImageMemoryRequirements(dev, timg, &tmr);
        VkMemoryAllocateInfo tmai = {
            .sType = VK_STRUCTURE_TYPE_MEMORY_ALLOCATE_INFO,
            .allocationSize = tmr.size,
            .memoryTypeIndex = memory_type(pdev, tmr.memoryTypeBits,
                VK_MEMORY_PROPERTY_DEVICE_LOCAL_BIT),
        };
        VkDeviceMemory timg_mem;
        CHECK(vkAllocateMemory(dev, &tmai, NULL, &timg_mem));
        CHECK(vkBindImageMemory(dev, timg, timg_mem, 0));
        VkImageViewCreateInfo tvci = {
            .sType = VK_STRUCTURE_TYPE_IMAGE_VIEW_CREATE_INFO,
            .image = timg,
            .viewType = VK_IMAGE_VIEW_TYPE_2D,
            .format = VK_FORMAT_R8G8B8A8_UNORM,
            .subresourceRange = { VK_IMAGE_ASPECT_COLOR_BIT, 0, 1, 0, 1 },
        };
        VkImageView tview;
        CHECK(vkCreateImageView(dev, &tvci, NULL, &tview));
        VkDescriptorImageInfo dii = {
            .sampler = sampler,
            .imageView = tview,
            .imageLayout = VK_IMAGE_LAYOUT_SHADER_READ_ONLY_OPTIMAL,
        };
        VkWriteDescriptorSet wds = {
            .sType = VK_STRUCTURE_TYPE_WRITE_DESCRIPTOR_SET,
            .dstSet = dset,
            .dstBinding = 0,
            .descriptorCount = 1,
            .descriptorType = VK_DESCRIPTOR_TYPE_COMBINED_IMAGE_SAMPLER,
            .pImageInfo = &dii,
        };
        vkUpdateDescriptorSets(dev, 1, &wds, 0, NULL);

        /* The quad: two triangles, positions and coordinates. */
        float quad[24] = {
            -0.9f, -0.9f, 0, 0,   0.9f, -0.9f, 1, 0,  -0.9f, 0.9f, 0, 1,
             0.9f, -0.9f, 1, 0,   0.9f,  0.9f, 1, 1,  -0.9f, 0.9f, 0, 1,
        };
        VkBufferCreateInfo qvci = {
            .sType = VK_STRUCTURE_TYPE_BUFFER_CREATE_INFO,
            .size = sizeof(quad),
            .usage = VK_BUFFER_USAGE_VERTEX_BUFFER_BIT,
        };
        VkBuffer qvb;
        CHECK(vkCreateBuffer(dev, &qvci, NULL, &qvb));
        VkMemoryRequirements qmr;
        vkGetBufferMemoryRequirements(dev, qvb, &qmr);
        VkMemoryAllocateInfo qmai = {
            .sType = VK_STRUCTURE_TYPE_MEMORY_ALLOCATE_INFO,
            .allocationSize = qmr.size,
            .memoryTypeIndex = memory_type(pdev, qmr.memoryTypeBits,
                VK_MEMORY_PROPERTY_HOST_VISIBLE_BIT |
                VK_MEMORY_PROPERTY_HOST_COHERENT_BIT),
        };
        VkDeviceMemory qvb_mem;
        CHECK(vkAllocateMemory(dev, &qmai, NULL, &qvb_mem));
        CHECK(vkBindBufferMemory(dev, qvb, qvb_mem, 0));
        void *qmap;
        CHECK(vkMapMemory(dev, qvb_mem, 0, sizeof(quad), 0, &qmap));
        memcpy(qmap, quad, sizeof(quad));
        vkUnmapMemory(dev, qvb_mem);

        VkPipelineShaderStageCreateInfo qstages[2] = {
            { .sType =
                  VK_STRUCTURE_TYPE_PIPELINE_SHADER_STAGE_CREATE_INFO,
              .stage = VK_SHADER_STAGE_VERTEX_BIT,
              .module = qvs_mod, .pName = "main" },
            { .sType =
                  VK_STRUCTURE_TYPE_PIPELINE_SHADER_STAGE_CREATE_INFO,
              .stage = VK_SHADER_STAGE_FRAGMENT_BIT,
              .module = qfs_mod, .pName = "main" },
        };
        VkVertexInputBindingDescription qbind = {
            .binding = 0, .stride = 16,
            .inputRate = VK_VERTEX_INPUT_RATE_VERTEX,
        };
        VkVertexInputAttributeDescription qattrs[2] = {
            { .location = 0, .binding = 0,
              .format = VK_FORMAT_R32G32_SFLOAT, .offset = 0 },
            { .location = 1, .binding = 0,
              .format = VK_FORMAT_R32G32_SFLOAT, .offset = 8 },
        };
        VkPipelineVertexInputStateCreateInfo qvin = {
            .sType =
                VK_STRUCTURE_TYPE_PIPELINE_VERTEX_INPUT_STATE_CREATE_INFO,
            .vertexBindingDescriptionCount = 1,
            .pVertexBindingDescriptions = &qbind,
            .vertexAttributeDescriptionCount = 2,
            .pVertexAttributeDescriptions = qattrs,
        };
        VkGraphicsPipelineCreateInfo qpci = gpci;
        qpci.pStages = qstages;
        qpci.pVertexInputState = &qvin;
        qpci.layout = layout2;
        VkPipeline qpipe;
        CHECK(vkCreateGraphicsPipelines(dev, VK_NULL_HANDLE, 1, &qpci,
                                        NULL, &qpipe));

        VkCommandBuffer cmd2;
        CHECK(vkAllocateCommandBuffers(dev, &cbai, &cmd2));
        CHECK(vkBeginCommandBuffer(cmd2, &cbbi));
        VkImageMemoryBarrier up = to_rt;
        up.image = timg;
        up.dstAccessMask = VK_ACCESS_TRANSFER_WRITE_BIT;
        up.newLayout = VK_IMAGE_LAYOUT_TRANSFER_DST_OPTIMAL;
        vkCmdPipelineBarrier(cmd2, VK_PIPELINE_STAGE_TOP_OF_PIPE_BIT,
                             VK_PIPELINE_STAGE_TRANSFER_BIT,
                             0, 0, NULL, 0, NULL, 1, &up);
        VkBufferImageCopy tcopy = {
            .imageSubresource = { VK_IMAGE_ASPECT_COLOR_BIT, 0, 0, 1 },
            .imageExtent = { TW, TH, 1 },
        };
        vkCmdCopyBufferToImage(cmd2, staging, timg,
                               VK_IMAGE_LAYOUT_TRANSFER_DST_OPTIMAL, 1,
                               &tcopy);
        VkImageMemoryBarrier rd = up;
        rd.srcAccessMask = VK_ACCESS_TRANSFER_WRITE_BIT;
        rd.dstAccessMask = VK_ACCESS_SHADER_READ_BIT;
        rd.oldLayout = VK_IMAGE_LAYOUT_TRANSFER_DST_OPTIMAL;
        rd.newLayout = VK_IMAGE_LAYOUT_SHADER_READ_ONLY_OPTIMAL;
        vkCmdPipelineBarrier(cmd2, VK_PIPELINE_STAGE_TRANSFER_BIT,
                             VK_PIPELINE_STAGE_FRAGMENT_SHADER_BIT,
                             0, 0, NULL, 0, NULL, 1, &rd);
        VkImageMemoryBarrier rt2 = to_rt;
        rt2.oldLayout = VK_IMAGE_LAYOUT_UNDEFINED;
        vkCmdPipelineBarrier(cmd2, VK_PIPELINE_STAGE_TOP_OF_PIPE_BIT,
                             VK_PIPELINE_STAGE_COLOR_ATTACHMENT_OUTPUT_BIT,
                             0, 0, NULL, 0, NULL, 1, &rt2);
        vkCmdBeginRendering(cmd2, &ri);
        vkCmdBindPipeline(cmd2, VK_PIPELINE_BIND_POINT_GRAPHICS, qpipe);
        vkCmdBindDescriptorSets(cmd2, VK_PIPELINE_BIND_POINT_GRAPHICS,
                                layout2, 0, 1, &dset, 0, NULL);
        vkCmdBindVertexBuffers(cmd2, 0, 1, &qvb, &zero);
        vkCmdDraw(cmd2, 6, 1, 0, 0);
        vkCmdEndRendering(cmd2);
        VkImageMemoryBarrier src2 = to_src;
        vkCmdPipelineBarrier(cmd2,
                             VK_PIPELINE_STAGE_COLOR_ATTACHMENT_OUTPUT_BIT,
                             VK_PIPELINE_STAGE_TRANSFER_BIT,
                             0, 0, NULL, 0, NULL, 1, &src2);
        vkCmdCopyImageToBuffer(cmd2, img,
                               VK_IMAGE_LAYOUT_TRANSFER_SRC_OPTIMAL, rb, 1,
                               &copy);
        vkCmdPipelineBarrier(cmd2, VK_PIPELINE_STAGE_TRANSFER_BIT,
                             VK_PIPELINE_STAGE_HOST_BIT,
                             0, 0, NULL, 1, &to_host, 0, NULL);
        CHECK(vkEndCommandBuffer(cmd2));
        CHECK(vkResetFences(dev, 1, &fence));
        VkSubmitInfo si2 = si;
        si2.pCommandBuffers = &cmd2;
        CHECK(vkQueueSubmit(queue, 1, &si2, fence));
        CHECK(vkWaitForFences(dev, 1, &fence, VK_TRUE,
                              10ull * 1000 * 1000 * 1000));

        unsigned char *qpx;
        CHECK(vkMapMemory(dev, rb_mem, 0, VK_WHOLE_SIZE, 0,
                          (void **)&qpx));
        unsigned char *a = qpx + ((H / 4) * W + W / 4) * 4;
        unsigned char *b = qpx + ((H / 4) * W + 3 * W / 4) * 4;
        int a_white = a[0] == 255 && a[1] == 255 && a[2] == 255;
        int b_blue = b[0] == 0 && b[1] == 0 && b[2] == 255;
        printf("quad upper-left quarter: %u %u %u (want 255 255 255)\n",
               a[0], a[1], a[2]);
        printf("quad upper-right quarter: %u %u %u (want 0 0 255)\n",
               b[0], b[1], b[2]);
        quad_ok = a_white && b_blue;
        FILE *q = fopen("out-quad.ppm", "wb");
        if (q) {
            fprintf(q, "P6\n%d %d\n255\n", W, H);
            for (int i = 0; i < W * H; i++)
                fwrite(qpx + i * 4, 1, 3, q);
            fclose(q);
        }
        vkUnmapMemory(dev, rb_mem);

        if (have_shader_object) {
            PFN_vkCreateShadersEXT cs = (PFN_vkCreateShadersEXT)
                vkGetDeviceProcAddr(dev, "vkCreateShadersEXT");
            PFN_vkGetShaderBinaryDataEXT gb =
                (PFN_vkGetShaderBinaryDataEXT)
                vkGetDeviceProcAddr(dev, "vkGetShaderBinaryDataEXT");
            PFN_vkDestroyShaderEXT ds = (PFN_vkDestroyShaderEXT)
                vkGetDeviceProcAddr(dev, "vkDestroyShaderEXT");
            export_one(dev, cs, gb, ds, VK_SHADER_STAGE_VERTEX_BIT,
                       VK_SHADER_STAGE_FRAGMENT_BIT, qvs, qvs_len,
                       NULL, 0, "quad.vert.nvkbin");
            export_one(dev, cs, gb, ds, VK_SHADER_STAGE_FRAGMENT_BIT, 0,
                       qfs, qfs_len, &dsl, 1, "quad.frag.nvkbin");
        }
    }

    /* =================================================================
     * Phase 3: the colour triangle - interpolation across a varying.
     * ================================================================= */
    int col_ok = 0;
    {
        size_t cvs_len, cfs_len;
        void *cvs = read_file("col.vert.spv", &cvs_len);
        void *cfs = read_file("col.frag.spv", &cfs_len);
        VkShaderModuleCreateInfo mci = {
            .sType = VK_STRUCTURE_TYPE_SHADER_MODULE_CREATE_INFO,
            .codeSize = cvs_len, .pCode = cvs,
        };
        VkShaderModule cvs_mod, cfs_mod;
        CHECK(vkCreateShaderModule(dev, &mci, NULL, &cvs_mod));
        mci.codeSize = cfs_len; mci.pCode = cfs;
        CHECK(vkCreateShaderModule(dev, &mci, NULL, &cfs_mod));

        float tri[15] = {
            -0.8f,  0.8f, 1, 0, 0,
             0.8f,  0.8f, 0, 1, 0,
             0.0f, -0.8f, 0, 0, 1,
        };
        VkBufferCreateInfo cvci = {
            .sType = VK_STRUCTURE_TYPE_BUFFER_CREATE_INFO,
            .size = sizeof(tri),
            .usage = VK_BUFFER_USAGE_VERTEX_BUFFER_BIT,
        };
        VkBuffer cvb;
        CHECK(vkCreateBuffer(dev, &cvci, NULL, &cvb));
        VkMemoryRequirements cmr;
        vkGetBufferMemoryRequirements(dev, cvb, &cmr);
        VkMemoryAllocateInfo cmai = {
            .sType = VK_STRUCTURE_TYPE_MEMORY_ALLOCATE_INFO,
            .allocationSize = cmr.size,
            .memoryTypeIndex = memory_type(pdev, cmr.memoryTypeBits,
                VK_MEMORY_PROPERTY_HOST_VISIBLE_BIT |
                VK_MEMORY_PROPERTY_HOST_COHERENT_BIT),
        };
        VkDeviceMemory cvb_mem;
        CHECK(vkAllocateMemory(dev, &cmai, NULL, &cvb_mem));
        CHECK(vkBindBufferMemory(dev, cvb, cvb_mem, 0));
        void *cmap;
        CHECK(vkMapMemory(dev, cvb_mem, 0, sizeof(tri), 0, &cmap));
        memcpy(cmap, tri, sizeof(tri));
        vkUnmapMemory(dev, cvb_mem);

        VkPipelineShaderStageCreateInfo cstages[2] = {
            { .sType =
                  VK_STRUCTURE_TYPE_PIPELINE_SHADER_STAGE_CREATE_INFO,
              .stage = VK_SHADER_STAGE_VERTEX_BIT,
              .module = cvs_mod, .pName = "main" },
            { .sType =
                  VK_STRUCTURE_TYPE_PIPELINE_SHADER_STAGE_CREATE_INFO,
              .stage = VK_SHADER_STAGE_FRAGMENT_BIT,
              .module = cfs_mod, .pName = "main" },
        };
        VkVertexInputBindingDescription cbind = {
            .binding = 0, .stride = 20,
            .inputRate = VK_VERTEX_INPUT_RATE_VERTEX,
        };
        VkVertexInputAttributeDescription cattrs[2] = {
            { .location = 0, .binding = 0,
              .format = VK_FORMAT_R32G32_SFLOAT, .offset = 0 },
            { .location = 1, .binding = 0,
              .format = VK_FORMAT_R32G32B32_SFLOAT, .offset = 8 },
        };
        VkPipelineVertexInputStateCreateInfo cvin = {
            .sType =
                VK_STRUCTURE_TYPE_PIPELINE_VERTEX_INPUT_STATE_CREATE_INFO,
            .vertexBindingDescriptionCount = 1,
            .pVertexBindingDescriptions = &cbind,
            .vertexAttributeDescriptionCount = 2,
            .pVertexAttributeDescriptions = cattrs,
        };
        VkGraphicsPipelineCreateInfo cpci = gpci;
        cpci.pStages = cstages;
        cpci.pVertexInputState = &cvin;
        VkPipeline cpipe;
        CHECK(vkCreateGraphicsPipelines(dev, VK_NULL_HANDLE, 1, &cpci,
                                        NULL, &cpipe));

        VkCommandBuffer cmd3;
        CHECK(vkAllocateCommandBuffers(dev, &cbai, &cmd3));
        CHECK(vkBeginCommandBuffer(cmd3, &cbbi));
        VkImageMemoryBarrier rt3 = to_rt;
        rt3.oldLayout = VK_IMAGE_LAYOUT_UNDEFINED;
        vkCmdPipelineBarrier(cmd3, VK_PIPELINE_STAGE_TOP_OF_PIPE_BIT,
                             VK_PIPELINE_STAGE_COLOR_ATTACHMENT_OUTPUT_BIT,
                             0, 0, NULL, 0, NULL, 1, &rt3);
        vkCmdBeginRendering(cmd3, &ri);
        vkCmdBindPipeline(cmd3, VK_PIPELINE_BIND_POINT_GRAPHICS, cpipe);
        vkCmdBindVertexBuffers(cmd3, 0, 1, &cvb, &zero);
        vkCmdDraw(cmd3, 3, 1, 0, 0);
        vkCmdEndRendering(cmd3);
        vkCmdPipelineBarrier(cmd3,
                             VK_PIPELINE_STAGE_COLOR_ATTACHMENT_OUTPUT_BIT,
                             VK_PIPELINE_STAGE_TRANSFER_BIT,
                             0, 0, NULL, 0, NULL, 1, &to_src);
        vkCmdCopyImageToBuffer(cmd3, img,
                               VK_IMAGE_LAYOUT_TRANSFER_SRC_OPTIMAL, rb, 1,
                               &copy);
        vkCmdPipelineBarrier(cmd3, VK_PIPELINE_STAGE_TRANSFER_BIT,
                             VK_PIPELINE_STAGE_HOST_BIT,
                             0, 0, NULL, 1, &to_host, 0, NULL);
        CHECK(vkEndCommandBuffer(cmd3));
        CHECK(vkResetFences(dev, 1, &fence));
        VkSubmitInfo si3 = si;
        si3.pCommandBuffers = &cmd3;
        CHECK(vkQueueSubmit(queue, 1, &si3, fence));
        CHECK(vkWaitForFences(dev, 1, &fence, VK_TRUE,
                              10ull * 1000 * 1000 * 1000));

        unsigned char *cpx;
        CHECK(vkMapMemory(dev, rb_mem, 0, VK_WHOLE_SIZE, 0,
                          (void **)&cpx));
        unsigned char *m = cpx + ((H / 2) * W + W / 2) * 4;
        int sum = m[0] + m[1] + m[2];
        col_ok = m[0] > 20 && m[1] > 20 && m[2] > 20
                 && sum > 150 && sum < 450;
        printf("colour centre: %u %u %u (want a three-way blend)\n",
               m[0], m[1], m[2]);
        FILE *o = fopen("out-col.ppm", "wb");
        if (o) {
            fprintf(o, "P6\n%d %d\n255\n", W, H);
            for (int i = 0; i < W * H; i++)
                fwrite(cpx + i * 4, 1, 3, o);
            fclose(o);
        }
        vkUnmapMemory(dev, rb_mem);

        if (have_shader_object) {
            PFN_vkCreateShadersEXT cs = (PFN_vkCreateShadersEXT)
                vkGetDeviceProcAddr(dev, "vkCreateShadersEXT");
            PFN_vkGetShaderBinaryDataEXT gb =
                (PFN_vkGetShaderBinaryDataEXT)
                vkGetDeviceProcAddr(dev, "vkGetShaderBinaryDataEXT");
            PFN_vkDestroyShaderEXT ds = (PFN_vkDestroyShaderEXT)
                vkGetDeviceProcAddr(dev, "vkDestroyShaderEXT");
            export_one(dev, cs, gb, ds, VK_SHADER_STAGE_VERTEX_BIT,
                       VK_SHADER_STAGE_FRAGMENT_BIT, cvs, cvs_len,
                       NULL, 0, "col.vert.nvkbin");
            export_one(dev, cs, gb, ds, VK_SHADER_STAGE_FRAGMENT_BIT, 0,
                       cfs, cfs_len, NULL, 0, "col.frag.nvkbin");
        }
    }

    printf(quad_ok ? "QUAD OK\n" : "QUAD WRONG\n");
    printf(col_ok ? "COLOUR OK\n" : "COLOUR WRONG\n");
    if (centre_ok && corner_ok && quad_ok && col_ok) {
        printf("TRIANGLE OK - the dump on stderr describes streams that "
               "really drew\n");
        return 0;
    }
    printf("TRIANGLE %s - something did not verify; the dump still "
           "captured whatever the driver did\n",
           (centre_ok && corner_ok) ? "OK, BUT A LATER PHASE FAILED"
                                    : "WRONG");
    return 1;
}
