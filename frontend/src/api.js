export class ApiError extends Error {
  constructor(status, message) {
    super(message)
    this.status = status
  }
}

async function request(path, { method = 'GET', token, body } = {}) {
  const headers = { Accept: 'application/json' }
  if (token) headers.Authorization = 'Bearer ' + token
  if (body) headers['Content-Type'] = 'application/json'

  const response = await fetch('/api' + path, {
    method,
    headers,
    body: body ? JSON.stringify(body) : undefined,
    cache: 'no-store',
  })
  if (response.status === 204) return

  const isJson = response.headers.get('content-type')?.includes('application/json')
  const result = isJson ? await response.json() : undefined
  if (!response.ok) {
    throw new ApiError(response.status, result?.error ?? 'Request failed (' + response.status + ').')
  }
  if (!isJson) throw new Error('The API returned an unexpected response.')
  return result
}

export const api = {
  login: (email, password) => request('/auth/login', { method: 'POST', body: { email, password } }),
  verify: (login_challenge_id, code) =>
    request('/auth/verify-2fa', { method: 'POST', body: { login_challenge_id, code } }),
  viewMyTasks: (token) => request('/tasks/view-my-tasks', { token }),
  listTasks: (token) => request('/tasks', { token }),
  createTask: (token, body) => request('/tasks', { method: 'POST', token, body }),
  assignTasks: (token, task_ids, assigned_to) =>
    request('/tasks/assign', { method: 'POST', token, body: { task_ids, assigned_to } }),
}
