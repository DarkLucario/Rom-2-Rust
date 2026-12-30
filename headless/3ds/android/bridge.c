#include <jni.h>
#include <stdint.h>
#include <stdbool.h>
#include <string.h>
#include <stdlib.h>

struct game { const char *path; const void *data; size_t size; const char *meta; };
extern void retro_init(void), retro_deinit(void), retro_unload_game(void), retro_run(void);
extern bool retro_load_game(const struct game *);
extern void retro_set_video_refresh(void (*)(const void *,unsigned,unsigned,size_t));
extern void retro_set_audio_sample_batch(size_t (*)(const int16_t *,size_t));
extern void retro_set_input_poll(void (*)(void));
extern void retro_set_input_state(int16_t (*)(unsigned,unsigned,unsigned,unsigned));
static uint32_t pixels[400*480];
static int16_t audio[4096];
static size_t count;
static unsigned buttons;
static bool picture, loaded;

static void video(const void *p,unsigned w,unsigned h,size_t pitch) {
    if (!p || w!=400 || h!=480 || pitch<1600) return;
    for (unsigned y=0;y<h;y++) {
        const uint32_t *row=(const uint32_t *)((const uint8_t*)p+y*pitch);
        for (unsigned x=0;x<w;x++) pixels[y*w+x]=0xff000000u|row[x];
    }
    picture=true;
}
static size_t sound(const int16_t *p,size_t frames) {
    if (!p || frames>(4096-count)/2) return 0;
    memcpy(audio+count,p,frames*4);
    count+=frames*2;
    return frames;
}
static void poll(void) {}
static int16_t input(unsigned port,unsigned device,unsigned index,unsigned id) {
    return port==0 && device==1 && !index && id<12 && ((buttons>>id)&1);
}
static void close_game(void) {
    if (loaded) { retro_unload_game(); retro_deinit(); loaded=false; }
}
JNIEXPORT jboolean JNICALL Java_org_rom2rust_azaharprobe_Player_open(JNIEnv *env,jclass c,jstring path) {
    close_game();
    const char *name=(*env)->GetStringUTFChars(env,path,NULL);
    if (!name) return false;
    retro_init();
    retro_set_video_refresh(video);
    retro_set_audio_sample_batch(sound);
    retro_set_input_poll(poll);
    retro_set_input_state(input);
    struct game info={.path=name};
    loaded=retro_load_game(&info);
    (*env)->ReleaseStringUTFChars(env,path,name);
    if (!loaded) retro_deinit();
    return loaded;
}
JNIEXPORT jint JNICALL Java_org_rom2rust_azaharprobe_Player_step(JNIEnv *env,jclass c,jint keys,jintArray frame,jshortArray samples) {
    if (!loaded || (*env)->GetArrayLength(env,frame)<400*480 || (*env)->GetArrayLength(env,samples)<4096) return -1;
    buttons=keys; count=0; picture=false;
    retro_run();
    if (!picture) return -1;
    (*env)->SetIntArrayRegion(env,frame,0,400*480,(const jint *)pixels);
    (*env)->SetShortArrayRegion(env,samples,0,count,audio);
    return count;
}
JNIEXPORT void JNICALL Java_org_rom2rust_azaharprobe_Player_finishCore(JNIEnv *env,jclass c) { close_game(); }

