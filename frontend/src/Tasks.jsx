import { useEffect, useState } from 'react'
import { api } from './api.js'

function TaskTable({ tasks, selected, onToggle, disabled }) {
  if (!tasks.length) return <p>No tasks yet.</p>

  return (
    <div className="table-wrap">
      <table>
        <thead>
          <tr>{onToggle && <th scope="col">Select</th>}
            <th scope="col">Task</th><th scope="col">Priority</th><th scope="col">Status</th>
            <th scope="col">Assigned to</th>
          </tr>
        </thead>
        <tbody>
          {tasks.map((task) => (
            <tr key={task.id}>
              {onToggle && <td>
                <input type="checkbox" aria-label={'Select ' + task.title}
                  disabled={disabled} checked={selected.includes(task.id)} onChange={() => onToggle(task.id)} />
              </td>}
              <th scope="row">{task.title}{task.description && <small>{task.description}</small>}</th>
              <td><span className={'priority ' + task.priority}>{task.priority}</span></td>
              <td>{task.status.replaceAll('_', ' ')}</td>
              <td>{task.assigned_to ?? 'Unassigned'}</td>
            </tr>
          ))}
        </tbody>
      </table>
    </div>
  )
}

export function AdminTasks({ token }) {
  const [tasks, setTasks] = useState(null)
  const [selected, setSelected] = useState([])
  const [notice, setNotice] = useState('')
  const [error, setError] = useState('')
  const [busy, setBusy] = useState(true)

  useEffect(() => {
    let active = true
    api.listTasks(token)
      .then((result) => { if (active) setTasks(result) })
      .catch((err) => { if (active) setError(err.message) })
      .finally(() => { if (active) setBusy(false) })
    return () => { active = false }
  }, [token])

  async function run(action) {
    setBusy(true)
    setNotice('')
    setError('')
    try {
      await action()
    } catch (err) {
      setError(err.message)
    } finally {
      setBusy(false)
    }
  }

  function create(event) {
    event.preventDefault()
    const form = event.currentTarget
    const data = Object.fromEntries(new FormData(form))
    run(async () => {
      const task = await api.createTask(token, data)
      setTasks((current) => [...(current ?? []), task])
      form.reset()
      setNotice('Task created.')
    })
  }

  function assign() {
    const email = 'jamesbond@example.com'
    run(async () => {
      await api.assignTasks(token, selected, email)
      setTasks((current) => current.map((task) =>
        selected.includes(task.id) ? { ...task, assigned_to: email } : task))
      setNotice('Assigned ' + selected.length + (selected.length === 1 ? ' task to James Bond.' : ' tasks to James Bond.'))
      setSelected([])
    })
  }

  function toggle(id) {
    setSelected((current) => current.includes(id) ? current.filter((item) => item !== id) : [...current, id])
  }

  return (
    <>
      <section className="panel">
        <h2>Create a task</h2>
        <form className="create" onSubmit={create}>
          <label>Title<input name="title" required maxLength={200} /></label>
          <label>Priority
            <select name="priority" defaultValue="medium">
              <option value="low">Low</option><option value="medium">Medium</option><option value="high">High</option>
            </select>
          </label>
          <label className="wide">Description <textarea name="description" rows={2} maxLength={800} /></label>
          <div className="wide"><button disabled={busy || !tasks}>Create task</button></div>
        </form>
      </section>
      <section className="panel">
        <div className="section-heading">
          <h2>Tasks {tasks && <small>{tasks.length}</small>}</h2>
          <button onClick={assign} disabled={busy || selected.length === 0 || selected.length > 100}>
            Assign to James Bond{selected.length > 0 && ' (' + selected.length + ')'}
          </button>
        </div>
        {busy && <p role="status">{tasks ? 'Saving…' : 'Loading tasks…'}</p>}
        {notice && <p className="success" role="status">{notice}</p>}
        {error && <p className="error" role="alert">{error}</p>}
        {!tasks && !busy && <button className="secondary"
          onClick={() => run(async () => setTasks(await api.listTasks(token)))}>Retry loading tasks</button>}
        {tasks && <TaskTable tasks={tasks} selected={selected} onToggle={toggle} disabled={busy} />}
      </section>
    </>
  )
}

export function StaffTasks({ token, initial }) {
  const [result, setResult] = useState(initial)
  const [busy, setBusy] = useState(false)
  const [error, setError] = useState('')

  async function request(action, forbiddenMessage) {
    setBusy(true)
    setError('')
    try {
      await action()
    } catch (err) {
      setError(err.status === 403 && forbiddenMessage ? forbiddenMessage : err.message)
    } finally {
      setBusy(false)
    }
  }

  return (
    <section className="panel">
      <div className="section-heading">
        <h2>My tasks <small>{result.summary.total_assigned_tasks}</small></h2>
        <button className="secondary" disabled={busy} onClick={() => request(async () => {
          setResult(await api.viewMyTasks(token))
        })}>Refresh tasks</button>
      </div>
      <p role="status">
        Cache {result.cache.hit ? 'hit' : 'miss'} · <code>cache.hit = {String(result.cache.hit)}</code>
      </p>
      {busy && <p role="status">Contacting the API…</p>}
      <TaskTable tasks={result.tasks} />
      <div className="actions staff-actions">
        <button className="secondary" disabled={busy} onClick={() => request(async () => {
          await api.createTask(token, { title: 'Staff permission check', priority: 'low' })
          setError('The API unexpectedly allowed a staff account to create a task.')
        }, '403 Forbidden. Only admins can create tasks.')}>Try creating a task</button>
      </div>
      {error && <p className="error" role="alert">{error}</p>}
    </section>
  )
}
