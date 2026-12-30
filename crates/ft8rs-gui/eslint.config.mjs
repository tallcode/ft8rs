import antfu from '@antfu/eslint-config'

export default antfu({
  ignores: ['gen/**', 'ui/vendor/**'],
  // Tests use node:test. Apply the JS rules without Vitest import rewrites.
  test: false,
  typescript: false,
  vue: false,
  rules: {
    // Report startup failures even when the Tauri bridge itself is unavailable.
    'no-console': [
      'error',
      {
        allow: ['error'],
      },
    ],
  },
})
