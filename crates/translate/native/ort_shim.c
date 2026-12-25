/*
 * Minimal C shim over the ONNX Runtime C API (1.20.x) for MailThread.
 *
 * The shim never links against onnxruntime.lib; it loads `onnxruntime.dll`
 * at runtime (LoadLibraryExW) so the application keeps working (including
 * all non-translation features) when the runtime DLL is absent.
 */
#include <stdint.h>
#include <stddef.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>

#include "onnxruntime_c_api.h"

#ifdef _WIN32
#include <windows.h>
#else
#error "MailThread translate shim currently supports Windows only"
#endif

static HMODULE g_lib = NULL;
static const OrtApiBase* g_base = NULL;
static const OrtApi* g_api = NULL;
static OrtEnv* g_env = NULL;
static OrtMemoryInfo* g_mem_info = NULL;
static OrtAllocator* g_alloc = NULL;

typedef struct MltSession {
    OrtSession* session;
} MltSession;

typedef struct MltValue {
    OrtValue* value;
} MltValue;

typedef struct MltTensorInfo {
    int64_t dims[16];
    int ndims;
    int elem_type;
    size_t len;
} MltTensorInfo;

static void set_err(char* err, int err_len, const char* msg) {
    if (err && err_len > 0) {
        if (!msg) msg = "unknown error";
        strncpy(err, msg, (size_t)err_len - 1);
        err[err_len - 1] = '\0';
    }
}

static int fail_status(OrtStatus* status, char* err, int err_len) {
    const char* msg = status ? g_api->GetErrorMessage(status) : "unknown ONNX Runtime error";
    set_err(err, err_len, msg);
    if (status) g_api->ReleaseStatus(status);
    return -1;
}

int mlt_ort_init(const uint16_t* dll_path_utf16, char* err, int err_len) {
    if (g_api != NULL) return 0;
    if (!dll_path_utf16) {
        set_err(err, err_len, "missing onnxruntime.dll path");
        return -1;
    }
    g_lib = LoadLibraryExW((LPCWSTR)dll_path_utf16, NULL, LOAD_WITH_ALTERED_SEARCH_PATH);
    if (!g_lib) {
        char buf[256];
        snprintf(buf, sizeof(buf), "LoadLibrary failed for onnxruntime.dll (winerr=%lu)", (unsigned long)GetLastError());
        set_err(err, err_len, buf);
        return -1;
    }
    typedef const OrtApiBase* (*GetApiBaseFn)(void);
    GetApiBaseFn get_base = (GetApiBaseFn)(void*)GetProcAddress(g_lib, "OrtGetApiBase");
    if (!get_base) {
        set_err(err, err_len, "OrtGetApiBase symbol not found in onnxruntime.dll");
        return -1;
    }
    g_base = get_base();
    if (!g_base) {
        set_err(err, err_len, "OrtGetApiBase returned null");
        return -1;
    }
    g_api = g_base->GetApi(ORT_API_VERSION);
    if (!g_api) {
        set_err(err, err_len, "onnxruntime.dll is older than required API version 20");
        return -1;
    }
    OrtStatus* st = g_api->CreateEnv(ORT_LOGGING_LEVEL_ERROR, "mailthread-translate", &g_env);
    if (st) return fail_status(st, err, err_len);
    st = g_api->CreateCpuMemoryInfo(OrtArenaAllocator, OrtMemTypeDefault, &g_mem_info);
    if (st) return fail_status(st, err, err_len);
    st = g_api->GetAllocatorWithDefaultOptions(&g_alloc);
    if (st) return fail_status(st, err, err_len);
    return 0;
}

const char* mlt_ort_version(void) {
    if (!g_base) return NULL;
    const char* v = g_base->GetVersionString();
    return v ? v : "";
}

MltSession* mlt_session_create(const void* model_data, size_t model_len, int threads, char* err, int err_len) {
    if (!g_api) {
        set_err(err, err_len, "ONNX Runtime not initialized");
        return NULL;
    }
    OrtSessionOptions* opts = NULL;
    OrtStatus* st = g_api->CreateSessionOptions(&opts);
    if (st) {
        fail_status(st, err, err_len);
        return NULL;
    }
    g_api->SetIntraOpNumThreads(opts, threads > 0 ? threads : 4);
    g_api->SetSessionGraphOptimizationLevel(opts, ORT_ENABLE_ALL);
    OrtSession* sess = NULL;
    st = g_api->CreateSessionFromArray(g_env, model_data, model_len, opts, &sess);
    g_api->ReleaseSessionOptions(opts);
    if (st) {
        fail_status(st, err, err_len);
        return NULL;
    }
    MltSession* out = (MltSession*)calloc(1, sizeof(MltSession));
    if (!out) {
        g_api->ReleaseSession(sess);
        set_err(err, err_len, "out of memory");
        return NULL;
    }
    out->session = sess;
    return out;
}

void mlt_session_free(MltSession* s) {
    if (!s) return;
    if (s->session && g_api) g_api->ReleaseSession(s->session);
    free(s);
}

int mlt_session_input_count(MltSession* s) {
    if (!s || !s->session || !g_api) return -1;
    size_t n = 0;
    if (g_api->SessionGetInputCount(s->session, &n)) return -1;
    return (int)n;
}

const char* mlt_session_input_name(MltSession* s, int index) {
    if (!s || !s->session || !g_api || index < 0) return NULL;
    char* name = NULL;
    if (g_api->SessionGetInputName(s->session, (size_t)index, g_alloc, &name)) return NULL;
    return name;
}

int mlt_session_output_count(MltSession* s) {
    if (!s || !s->session || !g_api) return -1;
    size_t n = 0;
    if (g_api->SessionGetOutputCount(s->session, &n)) return -1;
    return (int)n;
}

const char* mlt_session_output_name(MltSession* s, int index) {
    if (!s || !s->session || !g_api || index < 0) return NULL;
    char* name = NULL;
    if (g_api->SessionGetOutputName(s->session, (size_t)index, g_alloc, &name)) return NULL;
    return name;
}

int mlt_session_run(MltSession* s, int n_inputs, const char* const* input_names,
                    MltValue* const* input_values, int n_outputs, const char* const* output_names,
                    MltValue** output_values, char* err, int err_len) {
    if (!s || !s->session || !g_api) {
        set_err(err, err_len, "ONNX Runtime session not initialized");
        return -1;
    }
    const OrtValue** in_vals = NULL;
    OrtValue** out_vals = NULL;
    if (n_inputs > 0) {
        in_vals = (const OrtValue**)calloc((size_t)n_inputs, sizeof(OrtValue*));
        if (!in_vals) {
            set_err(err, err_len, "out of memory");
            return -1;
        }
        for (int i = 0; i < n_inputs; i++) {
            if (!input_values[i] || !input_values[i]->value) {
                free(in_vals);
                set_err(err, err_len, "null input tensor");
                return -1;
            }
            in_vals[i] = input_values[i]->value;
        }
    }
    if (n_outputs > 0) {
        out_vals = (OrtValue**)calloc((size_t)n_outputs, sizeof(OrtValue*));
        if (!out_vals) {
            free(in_vals);
            set_err(err, err_len, "out of memory");
            return -1;
        }
    }
    OrtStatus* st = g_api->Run(s->session, NULL, input_names, in_vals, (size_t)n_inputs,
                               output_names, (size_t)n_outputs, out_vals);
    free(in_vals);
    if (st) {
        for (int i = 0; i < n_outputs; i++) {
            if (out_vals[i]) g_api->ReleaseValue(out_vals[i]);
        }
        free(out_vals);
        return fail_status(st, err, err_len);
    }
    for (int i = 0; i < n_outputs; i++) {
        if (!out_vals[i]) {
            for (int j = 0; j < i; j++) {
                if (output_values[j]) {
                    g_api->ReleaseValue(output_values[j]->value);
                    output_values[j]->value = NULL;
                }
            }
            free(out_vals);
            set_err(err, err_len, "ONNX Runtime returned null output tensor");
            return -1;
        }
        if (!output_values[i]) {
            output_values[i] = (MltValue*)calloc(1, sizeof(MltValue));
            if (!output_values[i]) {
                for (int j = i; j < n_outputs; j++) {
                    if (out_vals[j]) g_api->ReleaseValue(out_vals[j]);
                }
                free(out_vals);
                set_err(err, err_len, "out of memory");
                return -1;
            }
        }
        output_values[i]->value = out_vals[i];
    }
    free(out_vals);
    return 0;
}

MltValue* mlt_value_from_raw(int dtype, const void* data, size_t data_len,
                             const int64_t* dims, int ndims, char* err, int err_len) {
    if (!g_api || !g_mem_info) {
        set_err(err, err_len, "ONNX Runtime not initialized");
        return NULL;
    }
    ONNXTensorElementDataType t;
    switch (dtype) {
        case 0: t = ONNX_TENSOR_ELEMENT_DATA_TYPE_INT64; break;
        case 1: t = ONNX_TENSOR_ELEMENT_DATA_TYPE_FLOAT; break;
        case 2: t = ONNX_TENSOR_ELEMENT_DATA_TYPE_BOOL; break;
        default:
            set_err(err, err_len, "unsupported tensor dtype");
            return NULL;
    }
    OrtValue* val = NULL;
    OrtStatus* st = g_api->CreateTensorWithDataAsOrtValue(
        g_mem_info, (void*)data, data_len, dims, (size_t)ndims, t, &val);
    if (st) {
        fail_status(st, err, err_len);
        return NULL;
    }
    MltValue* out = (MltValue*)calloc(1, sizeof(MltValue));
    if (!out) {
        g_api->ReleaseValue(val);
        set_err(err, err_len, "out of memory");
        return NULL;
    }
    out->value = val;
    return out;
}

void mlt_value_free(MltValue* v) {
    if (!v) return;
    if (v->value && g_api) g_api->ReleaseValue(v->value);
    free(v);
}

const void* mlt_value_data(MltValue* v) {
    if (!v || !v->value || !g_api) return NULL;
    void* p = NULL;
    if (g_api->GetTensorMutableData(v->value, &p)) return NULL;
    return p;
}

int mlt_value_info(MltValue* v, int64_t* dims_out, int cap_dims, int* elem_type_out, size_t* len_out) {
    if (!v || !v->value || !g_api) return -1;
    OrtTensorTypeAndShapeInfo* info = NULL;
    OrtStatus* st = g_api->GetTensorTypeAndShape(v->value, &info);
    if (st) {
        g_api->ReleaseStatus(st);
        return -1;
    }
    int rc = -1;
    size_t ndims = 0;
    size_t len = 0;
    if (g_api->GetDimensionsCount(info, &ndims) == NULL && ndims <= (size_t)cap_dims) {
        if (g_api->GetDimensions(info, dims_out, ndims) == NULL) {
            ONNXTensorElementDataType et = ONNX_TENSOR_ELEMENT_DATA_TYPE_UNDEFINED;
            g_api->GetTensorElementType(info, &et);
            if (elem_type_out) *elem_type_out = (int)et;
            if (g_api->GetTensorShapeElementCount(info, &len) == NULL) {
                if (len_out) *len_out = len;
                rc = (int)ndims;
            }
        }
    }
    g_api->ReleaseTensorTypeAndShapeInfo(info);
    return rc;
}

void mlt_ort_free(void* p) {
    if (p && g_alloc && g_alloc->Free) g_alloc->Free(g_alloc, p);
}

void mlt_shutdown(void) {
    if (g_api) {
        if (g_mem_info) { g_api->ReleaseMemoryInfo(g_mem_info); g_mem_info = NULL; }
        if (g_env) { g_api->ReleaseEnv(g_env); g_env = NULL; }
    }
    g_api = NULL;
    g_base = NULL;
    if (g_lib) { FreeLibrary(g_lib); g_lib = NULL; }
}
