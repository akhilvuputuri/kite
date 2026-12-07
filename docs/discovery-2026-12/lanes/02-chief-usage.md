# 02 - Chief usage from CloudWatch Logs

## Result: access failed, no log data was read

Date: 2026-12-07. Region: ap-southeast-1. Method: curl against the CloudWatch Logs JSON API (`aws` CLI not installed). The proxy-injected credentials worked: requests were signed and accepted as IAM user `chief-log-reader-cloud`. But every read action was denied by IAM policy.

### Exact errors

- **DescribeLogGroups** (HTTP 400):
  `AccessDeniedException: User: arn:aws:iam::<account-id>:user/chief-log-reader-cloud is not authorized to perform: logs:DescribeLogGroups on resource: arn:aws:logs:ap-southeast-1:<account-id>:log-group::log-stream: because no identity-based policy allows the logs:DescribeLogGroups action`
- **DescribeLogStreams**, tried on 11 guessed group names (`chief`, `/chief`, `/aws/chief`, `/ecs/chief`, `/aws/ecs/chief`, `/aws/codebuild/chief`, `/aws/lambda/chief`, `chief-build`, `chief-deploy`, `/chief/app`, `/chief/build`): each returned
  `... is not authorized to perform: logs:DescribeLogStreams on resource: ...log-group:<name> because no identity-based policy allows the logs:DescribeLogStreams action`
- **FilterLogEvents** on `chief`: `... not authorized to perform: logs:FilterLogEvents ... because no identity-based policy allows the logs:FilterLogEvents action`
- **StartQuery** on `chief`: `User with accountId: <account-id> is not authorized to perform StartQuery on resources chief.`

Each error says "no identity-based policy allows the action". That points to the IAM user having no CloudWatch Logs read permissions at all (or ones scoped to resources I could not discover). It does not mean the guessed groups are missing. Without DescribeLogGroups I could not list the real group names, so I stopped there rather than keep guessing.

## Findings about Kite usage

None. The logs show nothing about which Kite commands Chief runs, how often, how long steps take, warm or cold store, package counts, errors, version, or Chief's runtime. Nothing here should be read as evidence for or against any Kite path.

## To unblock

Attach a read-only policy to `chief-log-reader-cloud` that grants `logs:DescribeLogGroups` (resource `*`), plus `logs:DescribeLogStreams`, `logs:FilterLogEvents`, `logs:GetLogEvents`, `logs:StartQuery`, `logs:GetQueryResults` on the relevant log groups. Or give the exact log group names along with the per-group permissions. Note too that Docker image build output often never reaches CloudWatch (it goes to CI logs instead, such as GitHub Actions or CodeBuild). Ask the owner where Chief's image builds run.
