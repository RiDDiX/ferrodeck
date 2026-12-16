use jni::{EnvUnowned, errors::ThrowRuntimeExAndDefault, objects::JObject, refs::Global};
use std::sync::OnceLock;

// CPAL reads the AAudio buffer size via JNI even for the default device.
static APPLICATION: OnceLock<Global<JObject<'static>>> = OnceLock::new();

#[unsafe(no_mangle)]
pub extern "system" fn Java_app_ferrodeck_FerroDeckApp_initializeAudio<'local>(
    mut env: EnvUnowned<'local>,
    application: JObject<'local>,
) {
    env.with_env(|env| -> jni::errors::Result<()> {
        let vm = env.get_java_vm()?;
        let app = env.new_global_ref(&application)?;
        APPLICATION.get_or_init(|| {
            // SAFETY: Application.onCreate runs before the first player. The JVM and
            // global Application reference remain valid across activity changes.
            unsafe {
                ndk_context::initialize_android_context(vm.get_raw().cast(), app.as_raw().cast());
            }
            app
        });
        Ok(())
    })
    .resolve::<ThrowRuntimeExAndDefault>()
}
