#ifndef BOMCAD_FFI_H
#define BOMCAD_FFI_H

#include <stdint.h>
#include <stddef.h>
#include <stdbool.h>

#ifdef __cplusplus
extern "C" {
#endif

typedef struct BomcadSession BomcadSession;

typedef struct BomcadMeshBuffer {
    const char* id;
    const char* name;
    const char* body_name;
    const char* material_id; /* NULL if unmatched */
    float color_rgba[4];     /* linear RGB + alpha */
    float roughness;
    float metalness;
    float model_matrix[16];  /* column-major 4x4 */
    float bounds_min[3];
    float bounds_max[3];
    const float* vertices;   /* interleaved [px, py, pz, nx, ny, nz] * vertex_count */
    uint32_t vertex_count;
    const uint32_t* indices; /* triangle indices * index_count */
    uint32_t index_count;
    const float* edge_vertices; /* line segments [x0,y0,z0, x1,y1,z1] * (edge_vertex_count/2) */
    uint32_t edge_vertex_count;
} BomcadMeshBuffer;

typedef struct BomcadSceneBuffers {
    const BomcadMeshBuffer* meshes;
    uint32_t mesh_count;
    float scene_min[3];
    float scene_max[3];
    uint32_t total_triangles;
    uint32_t total_vertices;
    const char* model_key;
    const char* sha256;
    void* _internal;
} BomcadSceneBuffers;

typedef struct BomcadRoadInstance {
    float ax;
    float ay;
    float az;
    float bx;
    float by;
    float bz;
    float width;
    float height;
    uint32_t kind;  /* 0=Model, 1=Support, 2=Interface, 3=Bridge */
    uint32_t layer;
} BomcadRoadInstance;

typedef struct BomcadTrackSample {
    float x;
    float y;
    float z;
    float speed;
    uint32_t layer;
    uint32_t feature_id;
    uint32_t deposited;
} BomcadTrackSample;

typedef struct BomcadPrintBuffers {
    float bed_width;
    float bed_depth;
    float total_seconds;
    float default_speed;
    float sample_interval;
    uint32_t first_layer;
    uint32_t last_layer;
    float bounds_min[3];
    float bounds_max[3];
    const BomcadRoadInstance* roads;
    uint32_t road_count;
    const BomcadTrackSample* track;
    uint32_t track_count;
    const char* metadata_json;
    void* _internal;
} BomcadPrintBuffers;

typedef void (*BomcadUiCallback)(const char* event_json, void* user_data);

/* Session lifecycle */
BomcadSession* bomcad_open_sample(void);
BomcadSession* bomcad_open_folder(const char* path);
char* bomcad_reload(BomcadSession* session);
void bomcad_free(BomcadSession* session);

/* JSON queries (caller frees returned char* with bomcad_string_free) */
char* bomcad_get_overview_json(BomcadSession* session);
char* bomcad_get_parts_json(BomcadSession* session);
char* bomcad_get_changes_json(BomcadSession* session);
char* bomcad_get_guides_json(BomcadSession* session);
char* bomcad_get_cost_json(BomcadSession* session, const char* finish, uint32_t horizon);
char* bomcad_get_build_json(BomcadSession* session, const char* material_id, uint32_t quantity, const char* finish);
char* bomcad_get_plates_json(BomcadSession* session);
char* bomcad_get_fits_json(BomcadSession* session);
char* bomcad_compute_fit_json(BomcadSession* session, const char* model_key, const char* solid_a, const char* solid_b, const char* motion);
char* bomcad_pick_ray_json(BomcadSession* session, const char* model_key, float ox, float oy, float oz, float dx, float dy, float dz);
char* bomcad_section_json(BomcadSession* session, const char* model_key, float nx, float ny, float nz, float offset_mm);
char* bomcad_search_json(BomcadSession* session, const char* query, const char* category, uint32_t limit);
char* bomcad_run_checks_json(BomcadSession* session);
char* bomcad_record_stock_event_json(BomcadSession* session, const char* event_json);

/* GPU Buffers */
BomcadSceneBuffers* bomcad_load_scene(BomcadSession* session, const char* model_key);
void bomcad_scene_free(BomcadSceneBuffers* scene);

BomcadPrintBuffers* bomcad_load_print_playback(BomcadSession* session, const char* plate_or_material_id);
void bomcad_print_free(BomcadPrintBuffers* print_buf);

/* Headless PNG rendering & Finder Quick Look */
uint8_t* bomcad_render_png(BomcadSession* session, const char* model_key, const char* options_json, size_t* out_len);
uint8_t* bomcad_quicklook_png(const char* file_path, uint32_t width, uint32_t height, size_t* out_len);
void bomcad_bytes_free(uint8_t* ptr, size_t len);
void bomcad_string_free(char* ptr);

/* Embedded Streamable HTTP MCP Server (127.0.0.1) */
uint16_t bomcad_mcp_start(BomcadSession* session, uint16_t port, BomcadUiCallback callback, void* user_data);
void bomcad_mcp_stop(BomcadSession* session);
char* bomcad_mcp_status_json(BomcadSession* session);

#ifdef __cplusplus
}
#endif

#endif /* BOMCAD_FFI_H */
