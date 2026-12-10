// Chromium settings shared by the service and its tests.

export const AUDIO_ARGS = ['--autoplay-policy=no-user-gesture-required'];

/**
 * The bot never plays sound, so on Linux its Chromium is kept away from the desktop sound server
 * (PulseAudio or PipeWire's PulseAudio socket). Chromium then runs Web Audio on its own clock, so the
 * recording keeps wall-clock time whatever the machine's audio setup is (a virtual or idle sink can run
 * slow and shorten the recording), and several bots never share the owner's speakers.
 * Audio output stays enabled: Google Meet refuses browsers that report none.
 */
export function browserEnv(base: NodeJS.ProcessEnv = process.env): NodeJS.ProcessEnv {
  if (process.platform !== 'linux') return base;
  return { ...base, PULSE_SERVER: 'unix:/nonexistent/meetily-bot-no-sound' };
}
