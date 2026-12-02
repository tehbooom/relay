pub const VIEWER_AND_CAPABILITIES_QUERY: &str = r#"
query ViewerAndCapabilities {
  viewer {
    login
  }
  issueType: __type(name: "Issue") {
    fields {
      name
    }
  }
  pullRequestType: __type(name: "PullRequest") {
    fields {
      name
    }
  }
}
"#;

pub const ORG_TEAMS_QUERY: &str = r#"
query OrgTeams($org: String!, $login: String!, $endCursor: String) {
  organization(login: $org) {
    teams(first: 100, after: $endCursor, userLogins: [$login]) {
      pageInfo {
        hasNextPage
        endCursor
      }
      nodes {
        slug
        combinedSlug
      }
    }
  }
}
"#;

pub const SEARCH_DISCOVERY_QUERY: &str = r#"
query SearchDiscovery($q: String!, $endCursor: String) {
  search(type: ISSUE, query: $q, first: 100, after: $endCursor) {
    issueCount
    pageInfo {
      hasNextPage
      endCursor
    }
    nodes {
      __typename
      ... on Issue {
        id
        updatedAt
        repository {
          nameWithOwner
        }
      }
      ... on PullRequest {
        id
        updatedAt
        repository {
          nameWithOwner
        }
      }
    }
  }
}
"#;

pub fn build_hydrate_nodes_query(
    include_blocked_by: bool,
    include_merge_queue: bool,
    include_auto_merge: bool,
) -> String {
    let blocked_by_fields = if include_blocked_by {
        r#"
        blockedBy(first: 20) {
          totalCount
          nodes {
            ... on Issue {
              number
              title
              state
              url
              repository {
                nameWithOwner
              }
            }
          }
        }"#
    } else {
        ""
    };

    let merge_queue_fields = if include_merge_queue {
        r#"
        isInMergeQueue
        mergeQueueEntry {
          state
          position
          estimatedTimeToMerge
        }"#
    } else {
        ""
    };

    let auto_merge_fields = if include_auto_merge {
        r#"
      autoMergeRequest {
        enabledAt
      }"#
    } else {
        ""
    };

    format!(
        r#"query HydrateNodes($ids: [ID!]!) {{
  nodes(ids: $ids) {{
    __typename
    ... on Issue {{
      id
      number
      title
      url
      state
      createdAt
      updatedAt
      repository {{
        nameWithOwner
        isPrivate
      }}
      author {{
        login
      }}
      assignees(first: 20) {{
        nodes {{
          login
        }}
      }}
      labels(first: 50) {{
        nodes {{
          name
        }}
      }}{blocked_by_fields}
    }}
    ... on PullRequest {{
      id
      number
      title
      url
      state
      isDraft
      createdAt
      updatedAt
      repository {{
        nameWithOwner
        isPrivate
      }}
      author {{
        login
      }}
      assignees(first: 20) {{
        nodes {{
          login
        }}
      }}
      labels(first: 50) {{
        nodes {{
          name
        }}
      }}
      reviewDecision
      mergeable
      mergeStateStatus{merge_queue_fields}{auto_merge_fields}
      reviewRequests(first: 50) {{
        nodes {{
          requestedReviewer {{
            __typename
            ... on User {{
              login
            }}
            ... on Team {{
              slug
              combinedSlug
            }}
          }}
        }}
      }}
      latestReviews(first: 50) {{
        nodes {{
          author {{
            login
          }}
          state
          submittedAt
          commit {{
            oid
          }}
        }}
      }}
      reviewThreads(first: 100) {{
        totalCount
        nodes {{
          isResolved
          isOutdated
        }}
      }}
      commits(last: 1) {{
        nodes {{
          commit {{
            oid
            statusCheckRollup {{
              state
              contexts(first: 100) {{
                totalCount
                nodes {{
                  __typename
                  ... on CheckRun {{
                    name
                    status
                    conclusion
                  }}
                  ... on StatusContext {{
                    context
                    state
                  }}
                }}
              }}
            }}
          }}
        }}
      }}
    }}
  }}
}}"#
    )
}

pub const RETRY_MERGEABLE_QUERY: &str = r#"
query RetryMergeable($ids: [ID!]!) {
  nodes(ids: $ids) {
    ... on PullRequest {
      id
      mergeable
      mergeStateStatus
    }
  }
}
"#;
