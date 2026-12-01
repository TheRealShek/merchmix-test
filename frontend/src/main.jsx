import { useEffect, useState } from 'react'
import { createRoot } from 'react-dom/client'
import { api } from './api.js'
import { Login } from './Login.jsx'
import { AdminTasks, StaffTasks } from './Tasks.jsx'
import './style.css'

function Workspace({ token }) {
  const [result, setResult] = useState(null)
  const [error, setError] = useState('')

  useEffect(() => {
    let active = true
    // Load the signed-in user and their first task response in one request.
    api.viewMyTasks(token)
      .then((data) => { if (active) setResult(data) })
      .catch((err) => { if (active) setError(err.message) })
    return () => { active = false }
  }, [token])

  if (error) return <p className="error panel" role="alert">{error}</p>
  if (!result) return <p className="panel" role="status">Loading your workspace…</p>

  return (
    <>
      <div className="workspace-heading">
        <h1>{result.user.role === 'admin' ? 'Task administration' : 'Staff workspace'}</h1>
        <p>{result.user.email}</p>
      </div>
      {result.user.role === 'admin' ? <AdminTasks token={token} /> : <StaffTasks token={token} initial={result} />}
    </>
  )
}

function App() {
  // Keep the token in memory. Reloading the page starts a fresh sign-in.
  const [token, setToken] = useState(null)

  return (
    <>
      <header className="top"><div className="shell">
        <span>MerchMix Tasks</span>
        {token && <button className="secondary" onClick={() => setToken(null)}>Sign out</button>}
      </div></header>
      <main className="shell">
        {token ? <Workspace token={token} /> : <Login onSignIn={setToken} />}
      </main>
    </>
  )
}

createRoot(document.getElementById('root')).render(<App />)
