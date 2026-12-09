#include <dlfcn.h>
#include <errno.h>
#include <fcntl.h>
#include <jni.h>
#include <linux/fs.h>
#include <string.h>

// Android exposes ordinary rename to Java, but not Linux's no-replace flag.
// Kotlin supplies NUL-terminated filesystem UTF-8, including non-BMP characters.
JNIEXPORT jint JNICALL Java_dev_mobra_connekt_internal_NativeExclusiveRename_rename(
        JNIEnv *env, jobject self, jbyteArray source, jbyteArray target) {
    (void)self;
    // Bionic added this public symbol in API 30. On older Android versions,
    // return a capability result without invoking an unadvertised system call.
    typedef int (*rename_no_replace)(int, const char *, int, const char *, unsigned);
    rename_no_replace move = (rename_no_replace)dlsym(RTLD_DEFAULT, "renameat2");
    if (move == NULL) return ENOSYS;
    jbyte *from = (*env)->GetByteArrayElements(env, source, NULL);
    if (from == NULL) return ENOMEM;
    jbyte *to = (*env)->GetByteArrayElements(env, target, NULL);
    int result = ENOMEM;
    if (to != NULL) {
        jsize a = (*env)->GetArrayLength(env, source);
        jsize b = (*env)->GetArrayLength(env, target);
        result = EINVAL;
        if (a > 1 && b > 1 && memchr(from, 0, a) == from + a - 1 && memchr(to, 0, b) == to + b - 1) {
            result = move(AT_FDCWD, (const char *)from, AT_FDCWD, (const char *)to, RENAME_NOREPLACE) == 0 ? 0 : errno;
        }
        (*env)->ReleaseByteArrayElements(env, target, to, JNI_ABORT);
    }
    (*env)->ReleaseByteArrayElements(env, source, from, JNI_ABORT);
    return result;
}
