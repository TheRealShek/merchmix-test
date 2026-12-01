import { useState } from 'react'
import { api } from './api.js'

export function Login({ onSignIn }) {
  const [challenge, setChallenge] = useState(null)
  const [busy, setBusy] = useState(false)
  const [error, setError] = useState('')

  async function submit(event) {
    event.preventDefault()
    const form = event.currentTarget
    const values = new FormData(form)
    setBusy(true)
    setError('')

    try {
      if (challenge) {
        const result = await api.verify(challenge, values.get('code'))
        onSignIn(result.access_token)
      } else {
        const result = await api.login(values.get('email'), values.get('password'))
        form.reset()
        setChallenge(result.login_challenge_id)
      }
    } catch (err) {
      setError(err.message)
    } finally {
      setBusy(false)
    }
  }

  return (
    <section className="panel login">
      <h1>{challenge ? 'Verify your sign-in' : 'Sign in'}</h1>
      <form key={challenge ?? 'credentials'} onSubmit={submit}>
        {challenge ? (
          <>
            <p>Enter the six-digit code from the development email log.</p>
            <label>Verification code
              <input name="code" required inputMode="numeric" autoComplete="one-time-code" pattern="[0-9]{6}" maxLength={6} />
            </label>
          </>
        ) : (
          <>
            <label>Email
              <input name="email" type="email" required autoComplete="username" />
            </label>
            <label>Password
              <input name="password" type="password" required autoComplete="current-password" />
            </label>
          </>
        )}
        {error && <p className="error" role="alert">{error}</p>}
        <div className="actions">
          <button disabled={busy}>{busy ? 'Please wait…' : challenge ? 'Verify code' : 'Continue'}</button>
          {challenge && (
            <button type="button" className="secondary" disabled={busy} onClick={() => {
              setChallenge(null)
              setError('')
            }}>Back to sign in</button>
          )}
        </div>
      </form>
    </section>
  )
}
