#include <JavaScriptCore/JavaScriptCore.h>
#include <stdbool.h>
#include <stddef.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>

static char *dup_cstr(const char *s) {
    if (!s) {
        s = "";
    }
    size_t len = strlen(s);
    char *copy = (char *)malloc(len + 1);
    if (!copy) {
        return NULL;
    }
    memcpy(copy, s, len + 1);
    return copy;
}

static char *js_string_to_utf8(JSStringRef str) {
    if (!str) {
        return dup_cstr("");
    }
    size_t max_len = JSStringGetMaximumUTF8CStringSize(str);
    if (max_len == 0) {
        return dup_cstr("");
    }
    char *buf = (char *)malloc(max_len);
    if (!buf) {
        return NULL;
    }
    JSStringGetUTF8CString(str, buf, max_len);
    return buf;
}

static char *format_js_exception(JSContextRef ctx, JSValueRef exc) {
    if (!exc) {
        return dup_cstr("JavaScriptCore raised an unknown error");
    }
    JSObjectRef exc_obj = JSValueToObject(ctx, exc, NULL);
    if (exc_obj) {
        JSStringRef msg_key = JSStringCreateWithUTF8CString("message");
        JSValueRef msg_val = JSObjectGetProperty(ctx, exc_obj, msg_key, NULL);
        JSStringRelease(msg_key);
        if (msg_val && !JSValueIsUndefined(ctx, msg_val) && !JSValueIsNull(ctx, msg_val)) {
            JSStringRef msg_str = JSValueToStringCopy(ctx, msg_val, NULL);
            if (msg_str) {
                char *out = js_string_to_utf8(msg_str);
                JSStringRelease(msg_str);
                if (out && out[0] != '\0') {
                    return out;
                }
                free(out);
            }
        }
    }
    JSStringRef raw = JSValueToStringCopy(ctx, exc, NULL);
    if (raw) {
        char *out = js_string_to_utf8(raw);
        JSStringRelease(raw);
        return out;
    }
    return dup_cstr("JavaScriptCore exception");
}

static JSValueRef host_log_callback(
    JSContextRef ctx,
    JSObjectRef function,
    JSObjectRef this_object,
    size_t argument_count,
    const JSValueRef arguments[],
    JSValueRef *exception
) {
    (void)function;
    (void)this_object;
    (void)argument_count;
    (void)arguments;
    (void)exception;
    return JSValueMakeUndefined(ctx);
}

static void free_typed_array_bytes(void *bytes, void *deallocator_context) {
    (void)deallocator_context;
    free(bytes);
}

static JSObjectRef make_uint8_array(
    JSContextRef ctx,
    const uint8_t *data,
    size_t len,
    JSValueRef *exception
) {
    size_t alloc_len = len > 0 ? len : 1;
    void *copy = malloc(alloc_len);
    if (!copy) {
        return NULL;
    }
    if (len > 0 && data != NULL) {
        memcpy(copy, data, len);
    }
    JSObjectRef arr = JSObjectMakeTypedArrayWithBytesNoCopy(
        ctx,
        kJSTypedArrayTypeUint8Array,
        copy,
        len,
        free_typed_array_bytes,
        NULL,
        exception
    );
    if (!arr) {
        free(copy);
        return NULL;
    }
    return arr;
}

static bool eval_script(
    JSContextRef ctx,
    const char *code,
    const char *source_name,
    char **out_err
) {
    JSStringRef src = JSStringCreateWithUTF8CString(code);
    JSStringRef url = JSStringCreateWithUTF8CString(source_name);
    JSValueRef exc = NULL;
    JSEvaluateScript(ctx, src, NULL, url, 1, &exc);
    JSStringRelease(src);
    JSStringRelease(url);
    if (exc) {
        char *detail = format_js_exception(ctx, exc);
        size_t need = strlen(source_name) + strlen(detail ? detail : "") + 64;
        char *msg = (char *)malloc(need);
        if (msg) {
            snprintf(
                msg,
                need,
                "OpenCascade could not be started (%s: %s)",
                source_name,
                detail ? detail : "unknown error"
            );
            *out_err = msg;
        } else {
            *out_err = detail;
            detail = NULL;
        }
        free(detail);
        return false;
    }
    return true;
}

int bomcad_jsc_convert_step(
    const char *occt_js,
    const char *convert_cjs,
    const char *jsc_js,
    const uint8_t *wasm_bytes,
    size_t wasm_len,
    const uint8_t *step_bytes,
    size_t step_len,
    const char *name,
    const char *src_sha256,
    uint8_t **out_bytes,
    size_t *out_len,
    char **out_err
) {
    if (!out_bytes || !out_len || !out_err) {
        return 1;
    }
    *out_bytes = NULL;
    *out_len = 0;
    *out_err = NULL;

    if (!occt_js || !convert_cjs || !jsc_js || !wasm_bytes || wasm_len == 0 || !step_bytes) {
        *out_err = dup_cstr("missing required STEP converter scripts or input bytes");
        return 1;
    }

    JSGlobalContextRef ctx = JSGlobalContextCreate(NULL);
    if (!ctx) {
        *out_err = dup_cstr("JavaScriptCore did not start");
        return 1;
    }

    int rc = 1;
    JSObjectRef global = JSContextGetGlobalObject(ctx);
    JSObjectRef host = JSObjectMake(ctx, NULL, NULL);
    JSValueRef exc = NULL;

    JSStringRef log_key = JSStringCreateWithUTF8CString("log");
    JSObjectRef log_fn = JSObjectMakeFunctionWithCallback(ctx, log_key, host_log_callback);
    JSObjectSetProperty(ctx, host, log_key, log_fn, kJSPropertyAttributeNone, &exc);
    JSStringRelease(log_key);
    if (exc) {
        *out_err = format_js_exception(ctx, exc);
        goto cleanup;
    }

    JSObjectRef wasm_arr = make_uint8_array(ctx, wasm_bytes, wasm_len, &exc);
    if (!wasm_arr || exc) {
        *out_err = exc ? format_js_exception(ctx, exc) : dup_cstr("not enough memory to load OpenCascade WebAssembly");
        goto cleanup;
    }

    JSStringRef wasm_key = JSStringCreateWithUTF8CString("wasm");
    JSObjectSetProperty(ctx, host, wasm_key, wasm_arr, kJSPropertyAttributeNone, &exc);
    if (exc) {
        JSStringRelease(wasm_key);
        *out_err = format_js_exception(ctx, exc);
        goto cleanup;
    }

    JSStringRef host_key = JSStringCreateWithUTF8CString("bomcadHost");
    JSObjectSetProperty(ctx, global, host_key, host, kJSPropertyAttributeNone, &exc);
    JSStringRelease(host_key);
    if (exc) {
        JSStringRelease(wasm_key);
        *out_err = format_js_exception(ctx, exc);
        goto cleanup;
    }

    if (!eval_script(ctx, occt_js, "occt-import-js.js", out_err)
        || !eval_script(ctx, convert_cjs, "convert.cjs", out_err)
        || !eval_script(ctx, jsc_js, "jsc.js", out_err)) {
        JSStringRelease(wasm_key);
        goto cleanup;
    }

    JSObjectDeleteProperty(ctx, host, wasm_key, NULL);
    JSStringRelease(wasm_key);
    JSGarbageCollect(ctx);

    JSStringRef fn_key = JSStringCreateWithUTF8CString("bomcadStepConvert");
    JSValueRef fn_val = JSObjectGetProperty(ctx, global, fn_key, &exc);
    JSStringRelease(fn_key);
    if (exc || !fn_val || !JSValueIsObject(ctx, fn_val)) {
        *out_err = exc ? format_js_exception(ctx, exc) : dup_cstr("STEP converter entry point was not initialized");
        goto cleanup;
    }
    JSObjectRef fn_obj = JSValueToObject(ctx, fn_val, &exc);
    if (exc || !fn_obj || !JSObjectIsFunction(ctx, fn_obj)) {
        *out_err = exc ? format_js_exception(ctx, exc) : dup_cstr("STEP converter entry point is not callable");
        goto cleanup;
    }

    JSObjectRef input_arr = make_uint8_array(ctx, step_bytes, step_len, &exc);
    if (!input_arr || exc) {
        *out_err = exc ? format_js_exception(ctx, exc) : dup_cstr("not enough memory to read the STEP file");
        goto cleanup;
    }

    JSStringRef js_name = JSStringCreateWithUTF8CString(name ? name : "model.step");
    JSStringRef js_sha = JSStringCreateWithUTF8CString(src_sha256 ? src_sha256 : "");
    JSValueRef args[5];
    args[0] = input_arr;
    args[1] = JSValueMakeString(ctx, js_name);
    args[2] = JSValueMakeString(ctx, js_sha);
    args[3] = JSValueMakeNumber(ctx, 0.01);
    args[4] = JSValueMakeNumber(ctx, 5.0);

    JSValueRef result = JSObjectCallAsFunction(ctx, fn_obj, global, 5, args, &exc);
    JSStringRelease(js_name);
    JSStringRelease(js_sha);
    if (exc) {
        *out_err = format_js_exception(ctx, exc);
        goto cleanup;
    }
    if (!result || !JSValueIsObject(ctx, result)) {
        *out_err = dup_cstr("the STEP converter returned no geometry");
        goto cleanup;
    }

    JSObjectRef res_obj = JSValueToObject(ctx, result, &exc);
    if (exc || !res_obj) {
        *out_err = exc ? format_js_exception(ctx, exc) : dup_cstr("the STEP converter returned an unexpected result");
        goto cleanup;
    }

    void *ptr = JSObjectGetTypedArrayBytesPtr(ctx, res_obj, &exc);
    if (exc || !ptr) {
        *out_err = exc ? format_js_exception(ctx, exc) : dup_cstr("the STEP converter did not return scene bytes");
        goto cleanup;
    }
    size_t byte_len = JSObjectGetTypedArrayByteLength(ctx, res_obj, &exc);
    if (exc || byte_len == 0) {
        *out_err = exc ? format_js_exception(ctx, exc) : dup_cstr("the STEP converter returned an empty scene");
        goto cleanup;
    }

    uint8_t *copy = (uint8_t *)malloc(byte_len);
    if (!copy) {
        *out_err = dup_cstr("not enough memory to copy converted STEP geometry");
        goto cleanup;
    }
    memcpy(copy, ptr, byte_len);
    *out_bytes = copy;
    *out_len = byte_len;
    rc = 0;

cleanup:
    JSGarbageCollect(ctx);
    JSGlobalContextRelease(ctx);
    return rc;
}

void bomcad_jsc_free(void *ptr) {
    free(ptr);
}
