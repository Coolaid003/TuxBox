// Log the subgroup settings each pipeline stage is created with.
//
// vkd3d-proton pins a shader's wave size by chaining
// VkPipelineShaderStageRequiredSubgroupSizeCreateInfo to the stage, and sets
// ALLOW_VARYING or REQUIRE_FULL in its flags, from what it reads in the DXIL.
// A shader replaced through VKD3D_SHADER_OVERRIDE loses that metadata. This
// layer appends to the file named by TUXBOX_SUBGROUP_LOG:
//
//   device subgroup=MIN..MAX stages=0xREQUIRED_STAGES control=0|1 full=0|1
//   stage KIND 0xSTAGE flags=0xFLAGS required=SIZE|none code=BYTES|-
//
// `control` and `full` say whether the device was created with
// subgroupSizeControl and computeFullSubgroups enabled. `code` is the size of a
// SPIR-V module passed inline, or - for a VkShaderModule. The layer only reads;
// it changes no arguments.
#define _GNU_SOURCE
#include <vulkan/vk_layer.h>
#include <fcntl.h>
#include <pthread.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <unistd.h>

struct dispatch {
    void *key;
    VkInstance instance;
    PFN_vkGetInstanceProcAddr instance_proc;
    PFN_vkGetDeviceProcAddr device_proc;
    PFN_vkDestroyInstance destroy_instance;
    PFN_vkDestroyDevice destroy_device;
    PFN_vkCreateComputePipelines compute;
    PFN_vkCreateGraphicsPipelines graphics;
    struct dispatch *next;
};

static struct dispatch *instances, *devices;
static pthread_mutex_t lock = PTHREAD_MUTEX_INITIALIZER;
static int log_fd = -2;

static void *dispatch_key(const void *object) {
    void *key;
    memcpy(&key, object, sizeof(key));
    return key;
}

static struct dispatch *find(struct dispatch *list, const void *object) {
    void *key = dispatch_key(object);
    pthread_mutex_lock(&lock);
    while (list && list->key != key)
        list = list->next;
    pthread_mutex_unlock(&lock);
    return list;
}

static void add(struct dispatch **list, struct dispatch *entry) {
    pthread_mutex_lock(&lock);
    entry->next = *list;
    *list = entry;
    pthread_mutex_unlock(&lock);
}

static struct dispatch *take(struct dispatch **list, const void *object) {
    void *key = dispatch_key(object);
    pthread_mutex_lock(&lock);
    struct dispatch **link = list;
    while (*link && (*link)->key != key)
        link = &(*link)->next;
    struct dispatch *entry = *link;
    if (entry)
        *link = entry->next;
    pthread_mutex_unlock(&lock);
    return entry;
}

static void record(const char *line, int length) {
    if (length <= 0)
        return;
    pthread_mutex_lock(&lock);
    if (log_fd == -2) {
        const char *path = getenv("TUXBOX_SUBGROUP_LOG");
        log_fd = path ? open(path, O_WRONLY | O_CREAT | O_APPEND | O_CLOEXEC, 0600) : -1;
    }
    if (log_fd >= 0 && write(log_fd, line, (size_t)length) != length) {
    }
    pthread_mutex_unlock(&lock);
}

static const void *chained(const void *next, VkStructureType type) {
    const VkBaseInStructure *item = next;
    while (item && item->sType != type)
        item = item->pNext;
    return item;
}

static void log_stages(const char *kind, uint32_t count, const VkPipelineShaderStageCreateInfo *stages) {
    for (uint32_t i = 0; stages && i < count; i++) {
        const VkPipelineShaderStageRequiredSubgroupSizeCreateInfo *size =
            chained(stages[i].pNext, VK_STRUCTURE_TYPE_PIPELINE_SHADER_STAGE_REQUIRED_SUBGROUP_SIZE_CREATE_INFO);
        const VkShaderModuleCreateInfo *code = chained(stages[i].pNext, VK_STRUCTURE_TYPE_SHADER_MODULE_CREATE_INFO);
        char required[16] = "none", bytes[24] = "-", line[160];
        if (size)
            snprintf(required, sizeof(required), "%u", size->requiredSubgroupSize);
        if (code)
            snprintf(bytes, sizeof(bytes), "%zu", code->codeSize);
        record(line, snprintf(line, sizeof(line), "stage %s 0x%x flags=0x%x required=%s code=%s\n", kind,
                              (unsigned)stages[i].stage, (unsigned)stages[i].flags, required, bytes));
    }
}

static VKAPI_ATTR VkResult VKAPI_CALL create_compute(VkDevice device, VkPipelineCache cache, uint32_t count,
        const VkComputePipelineCreateInfo *infos, const VkAllocationCallbacks *allocator, VkPipeline *pipelines) {
    const struct dispatch *entry = find(devices, device);
    for (uint32_t i = 0; i < count; i++)
        log_stages("compute", 1, &infos[i].stage);
    return entry->compute(device, cache, count, infos, allocator, pipelines);
}

static VKAPI_ATTR VkResult VKAPI_CALL create_graphics(VkDevice device, VkPipelineCache cache, uint32_t count,
        const VkGraphicsPipelineCreateInfo *infos, const VkAllocationCallbacks *allocator, VkPipeline *pipelines) {
    const struct dispatch *entry = find(devices, device);
    for (uint32_t i = 0; i < count; i++)
        log_stages("graphics", infos[i].stageCount, infos[i].pStages);
    return entry->graphics(device, cache, count, infos, allocator, pipelines);
}

static VKAPI_ATTR VkResult VKAPI_CALL create_instance(const VkInstanceCreateInfo *info,
        const VkAllocationCallbacks *allocator, VkInstance *instance) {
    VkLayerInstanceCreateInfo *chain = (VkLayerInstanceCreateInfo *)info->pNext;
    while (chain && (chain->sType != VK_STRUCTURE_TYPE_LOADER_INSTANCE_CREATE_INFO ||
                     chain->function != VK_LAYER_LINK_INFO))
        chain = (VkLayerInstanceCreateInfo *)chain->pNext;
    if (!chain || !chain->u.pLayerInfo)
        return VK_ERROR_INITIALIZATION_FAILED;
    PFN_vkGetInstanceProcAddr next = chain->u.pLayerInfo->pfnNextGetInstanceProcAddr;
    PFN_vkCreateInstance create = (PFN_vkCreateInstance)next(NULL, "vkCreateInstance");
    struct dispatch *entry = calloc(1, sizeof(*entry));
    if (!create || !entry) {
        free(entry);
        return VK_ERROR_INITIALIZATION_FAILED;
    }
    chain->u.pLayerInfo = chain->u.pLayerInfo->pNext;
    VkResult result = create(info, allocator, instance);
    if (result != VK_SUCCESS) {
        free(entry);
        return result;
    }
    entry->key = dispatch_key(*instance);
    entry->instance = *instance;
    entry->instance_proc = next;
    entry->destroy_instance = (PFN_vkDestroyInstance)next(*instance, "vkDestroyInstance");
    add(&instances, entry);
    return result;
}

static VKAPI_ATTR void VKAPI_CALL destroy_instance(VkInstance instance, const VkAllocationCallbacks *allocator) {
    if (!instance)
        return;
    struct dispatch *entry = take(&instances, instance);
    if (entry) {
        entry->destroy_instance(instance, allocator);
        free(entry);
    }
}

// The device's subgroup limits, and whether the caller enabled size control.
static void log_device(VkPhysicalDevice physical, const VkDeviceCreateInfo *info) {
    const struct dispatch *instance = find(instances, physical);
    PFN_vkGetPhysicalDeviceProperties2 properties2 = instance ? (PFN_vkGetPhysicalDeviceProperties2)
        instance->instance_proc(instance->instance, "vkGetPhysicalDeviceProperties2") : NULL;
    VkPhysicalDeviceSubgroupSizeControlProperties size = {
        .sType = VK_STRUCTURE_TYPE_PHYSICAL_DEVICE_SUBGROUP_SIZE_CONTROL_PROPERTIES};
    VkPhysicalDeviceProperties2 properties = {.sType = VK_STRUCTURE_TYPE_PHYSICAL_DEVICE_PROPERTIES_2, .pNext = &size};
    if (properties2)
        properties2(physical, &properties);
    int control = 0, full = 0;
    const VkPhysicalDeviceVulkan13Features *v13 =
        chained(info->pNext, VK_STRUCTURE_TYPE_PHYSICAL_DEVICE_VULKAN_1_3_FEATURES);
    const VkPhysicalDeviceSubgroupSizeControlFeatures *ext =
        chained(info->pNext, VK_STRUCTURE_TYPE_PHYSICAL_DEVICE_SUBGROUP_SIZE_CONTROL_FEATURES);
    if (v13) {
        control = v13->subgroupSizeControl;
        full = v13->computeFullSubgroups;
    }
    if (ext) {
        control |= ext->subgroupSizeControl;
        full |= ext->computeFullSubgroups;
    }
    char line[128];
    record(line, snprintf(line, sizeof(line), "device subgroup=%u..%u stages=0x%x control=%d full=%d\n",
                          size.minSubgroupSize, size.maxSubgroupSize, (unsigned)size.requiredSubgroupSizeStages,
                          control, full));
}

static VKAPI_ATTR VkResult VKAPI_CALL create_device(VkPhysicalDevice physical, const VkDeviceCreateInfo *info,
        const VkAllocationCallbacks *allocator, VkDevice *device) {
    VkLayerDeviceCreateInfo *chain = (VkLayerDeviceCreateInfo *)info->pNext;
    while (chain && (chain->sType != VK_STRUCTURE_TYPE_LOADER_DEVICE_CREATE_INFO ||
                     chain->function != VK_LAYER_LINK_INFO))
        chain = (VkLayerDeviceCreateInfo *)chain->pNext;
    if (!chain || !chain->u.pLayerInfo)
        return VK_ERROR_INITIALIZATION_FAILED;
    PFN_vkGetInstanceProcAddr instance_proc = chain->u.pLayerInfo->pfnNextGetInstanceProcAddr;
    PFN_vkGetDeviceProcAddr device_proc = chain->u.pLayerInfo->pfnNextGetDeviceProcAddr;
    PFN_vkCreateDevice create = (PFN_vkCreateDevice)instance_proc(NULL, "vkCreateDevice");
    struct dispatch *entry = calloc(1, sizeof(*entry));
    if (!create || !entry) {
        free(entry);
        return VK_ERROR_INITIALIZATION_FAILED;
    }
    chain->u.pLayerInfo = chain->u.pLayerInfo->pNext;
    VkResult result = create(physical, info, allocator, device);
    if (result != VK_SUCCESS) {
        free(entry);
        return result;
    }
    log_device(physical, info);
    entry->key = dispatch_key(*device);
    entry->device_proc = device_proc;
    entry->destroy_device = (PFN_vkDestroyDevice)device_proc(*device, "vkDestroyDevice");
    entry->compute = (PFN_vkCreateComputePipelines)device_proc(*device, "vkCreateComputePipelines");
    entry->graphics = (PFN_vkCreateGraphicsPipelines)device_proc(*device, "vkCreateGraphicsPipelines");
    add(&devices, entry);
    return result;
}

static VKAPI_ATTR void VKAPI_CALL destroy_device(VkDevice device, const VkAllocationCallbacks *allocator) {
    if (!device)
        return;
    struct dispatch *entry = take(&devices, device);
    if (entry) {
        entry->destroy_device(device, allocator);
        free(entry);
    }
}

static VKAPI_ATTR PFN_vkVoidFunction VKAPI_CALL get_device_proc(VkDevice device, const char *name) {
    if (!strcmp(name, "vkGetDeviceProcAddr"))
        return (PFN_vkVoidFunction)get_device_proc;
    if (!device)
        return NULL;
    const struct dispatch *entry = find(devices, device);
    if (!entry)
        return NULL;
    if (!strcmp(name, "vkDestroyDevice"))
        return (PFN_vkVoidFunction)destroy_device;
    if (!strcmp(name, "vkCreateComputePipelines"))
        return entry->compute ? (PFN_vkVoidFunction)create_compute : NULL;
    if (!strcmp(name, "vkCreateGraphicsPipelines"))
        return entry->graphics ? (PFN_vkVoidFunction)create_graphics : NULL;
    return entry->device_proc(device, name);
}

static VKAPI_ATTR PFN_vkVoidFunction VKAPI_CALL get_instance_proc(VkInstance instance, const char *name) {
    if (!strcmp(name, "vkCreateInstance"))
        return (PFN_vkVoidFunction)create_instance;
    if (!strcmp(name, "vkGetInstanceProcAddr"))
        return (PFN_vkVoidFunction)get_instance_proc;
    if (!strcmp(name, "vkGetDeviceProcAddr"))
        return (PFN_vkVoidFunction)get_device_proc;
    if (!instance)
        return NULL;
    const struct dispatch *entry = find(instances, instance);
    if (!entry)
        return NULL;
    if (!strcmp(name, "vkDestroyInstance"))
        return (PFN_vkVoidFunction)destroy_instance;
    if (!strcmp(name, "vkCreateDevice"))
        return (PFN_vkVoidFunction)create_device;
    return entry->instance_proc(instance, name);
}

VKAPI_ATTR VkResult VKAPI_CALL vkNegotiateLoaderLayerInterfaceVersion(VkNegotiateLayerInterface *info) {
    if (!info || info->sType != LAYER_NEGOTIATE_INTERFACE_STRUCT || info->loaderLayerInterfaceVersion < 2)
        return VK_ERROR_INITIALIZATION_FAILED;
    info->loaderLayerInterfaceVersion = 2;
    info->pfnGetInstanceProcAddr = get_instance_proc;
    info->pfnGetDeviceProcAddr = get_device_proc;
    info->pfnGetPhysicalDeviceProcAddr = NULL;
    return VK_SUCCESS;
}
